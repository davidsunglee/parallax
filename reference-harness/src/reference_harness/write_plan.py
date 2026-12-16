"""Write grading: what a golden write statement must be for the input it renders.

One neutral write input (①) and one golden statement (②) are cross-checked here,
for every lane that authors a write — write sequences, conflicts, bitemporal
milestone closes, pk generation, and Unit Work Scenario steps. A caller states a
case, an entity, and the statement it is grading, and gets back a classified row,
a derived bind row, an address, or a refusal.

What this module decides internally: how a flat attribute-named row resolves to
physical columns and a primary key, which (target, mutation) pair may observe a
version, what a milestone close's address binds and in which order, which column
carries the optimistic version or the inheritance tag, and how a rendered
statement is taken apart — its column lists, its assignments, where its predicate
begins, and which object it addresses. SQL text is scanned and parsed here and
nowhere else in the harness's write grading: a physical name may be reserved and
therefore quoted, a comma or a `where` may sit inside an identifier, and a
subquery's predicate belongs to the inner query, so every reader that takes a
golden apart goes through one grammar rather than a pattern of its own.

What stays outside: case-shape routing, provisioning, the ordered composition of
a lane's own steps, Object Query semantics, and the model facts
:mod:`.inheritance` and :mod:`.storage_layout` own — this module consumes those
rather than re-deriving them.
"""

from __future__ import annotations

import contextlib
import datetime as dt
from collections.abc import Callable, Iterable, Iterator, Mapping
from dataclasses import dataclass
from typing import Any, NamedTuple

import sqlglot
from sqlglot import exp
from sqlglot.expressions.core import Expr

from ._sql_placeholders import transparent_placeholder
from ._statement_bind_inference import ColumnArrayShapeError, column_array_rows
from .case import Case, Entity, states_revision, write_entry_rows
from .case_assertions import CaseFailure, write_value_equal
from .database_binding import PhysicalTable
from .document_codec import encode_collection, encode_document, encode_leaf
from .inheritance import tag_of
from .sql_canonical import sqlglot_dialect
from .sql_tables import physical_name, physical_table_of
from .storage_layout import DocumentMember, is_scalar_collection
from .temporality import TEMPORAL_DIMENSION_RANK

# --- the write verbs and control keys a neutral write input speaks ---------------


# The mutations that OPEN a row with no prior state to close: the unbounded
# `insert` and its Valid-Time-bounded `insertUntil` sibling. Such an entry
# resolves no source — there is no row for a read to return — and on a temporal
# target it opens a rectangle rather than splitting one.
OPENING_MUTATIONS = ("insert", "insertUntil")

_KEYED_MUTATIONS = (
    *OPENING_MUTATIONS,
    "amend",
    "replace",
    "delete",
    "terminate",
    "amendUntil",
    "replaceUntil",
    "terminateUntil",
)

# The ONE reserved observation control key a case write row may spell
# (`compatibility-case.schema.json` `$defs/writeRow`). Which (target, mutation)
# pair is entitled to spell it is :func:`_observation_refusal`'s answer — one
# shared `writeRow` definition spans every authoring location, so the schema
# cannot express it.
_VERSION_OBSERVATION_KEY = "observedVersion"

# The two halves of an observed milestone's own EDGE coordinate. Neither is a
# write-row key in any authoring location (`compatibility-case.schema.json`
# `$defs/writeRow`): a temporal write observes a whole predecessor milestone,
# which no flat row cell can name. Named here so a row that spells one is refused
# by the rule rather than by the generic "not a member" diagnosis.
_MILESTONE_COORDINATE_KEYS = ("observedTxStart", "observedValidStart")


# --- what one choreography unit's keyed writes owe -------------------------------


def _entry_entity(case: Case, entry: dict[str, Any]) -> Entity:
    """The Entity one write entry targets, resolved from the spelling it authored
    — canonical or an unambiguous bare local name, which name one Entity."""
    return case.model.entity(entry.get("entity", ""))


def _entry_object_keys(case: Case, entry: dict[str, Any]) -> list[tuple[str, tuple[Any, ...]]]:
    """Which object each of ``entry``'s rows names, by its declared primary key.

    The entity's flattened definition carries the family's key, so a concrete
    subtype resolves the same key its root declares, and each object is named by
    the CANONICAL Entity spelling, so two entries spelling one target differently
    name one object rather than two.
    """
    entity = _entry_entity(case, entry)
    names = [a["name"] for a in entity.attributes if a.get("primaryKey")]
    return [
        (entity.canonical_name, tuple(repr(row.get(name)) for name in names))
        for row in write_entry_rows(entry)
    ]


type AcquiredStart = Callable[[dict[str, Any]], tuple[Any, Any] | None]
"""The Valid-Time ``[start, end)`` of the row a Locking target
Bitemporal entry's acquisition holds — the rectangle its ``validFrom`` lies in —
or ``None`` where the case's history does not tell."""


def unit_resolving_reads(
    case: Case, entries: list[dict[str, Any]], *, acquired_start: AcquiredStart | None = None
) -> int:
    """The resolving reads ONE choreography unit owes: one per target Entity whose
    existing-row keyed writes address a row this unit did not itself open.

    A keyed write verb is stated against a value the caller holds, so a unit
    writing against existing state reads it first — once per Entity, resolving
    every row of that Entity the unit addresses, because a read interleaved
    between two writes would force-flush the first and destroy the batch collapse
    the goldens pin. Two kinds of entry owe nothing: an insert
    OPENS its row, and a row an earlier entry of the same unit opened is
    read-your-own-writes.

    A target entry resolves no source either. Under Locking it owes
    one acquisition of each object it writes instead, which a second write of
    the same object reuses. A temporal one also owes the coverage reads its
    flush makes for the window its entries reach together
    (:func:`flush_coverage_reads`), less what every such entry's acquisition
    already holds: a Transaction-Time-Only row holds it all, and a Bitemporal one
    whatever ``acquired_start`` places it over. An object whose writes need no
    cell of its current row (:func:`binds_from_stated_start`) owes none and
    settles at planning. An amendment assigning nothing
    is dropped with no database work, so it owes no acquisition or coverage and
    ends no run of shared reads.

    A target entry is a scenario submission stating a revision, or a
    writeSequence target step as :attr:`~reference_harness.case.Case.write_sequence`
    states it. Targets are counted by their canonical spelling, so two entries
    naming one Entity two ways owe one read between them.
    """
    opened: set[tuple[str, tuple[Any, ...]]] = set()
    needed: set[str] = set()
    acquired: set[tuple[str, tuple[Any, ...]]] = set()
    coverage: dict[tuple[str, tuple[Any, ...]], list[_TargetWindow]] = {}
    targeted: dict[tuple[str, tuple[Any, ...]], tuple[Entity, list[str]]] = {}
    settled: list[SettledObject] = []
    for entry in entries:
        entity = _entry_entity(case, entry)
        keys = _entry_object_keys(case, entry)
        written = _settled_objects(entity, entry, keys)
        settled.extend(written)
        if entry.get("target") is True or states_revision(entry):
            acquires = _acquires(case, entity)
            if acquires and not assigns_nothing(entity, entry):
                acquired.update(keys)
            if entity.is_temporal:
                window = _target_window(entity, entry, acquires, acquired_start)
                for item in written:
                    coverage.setdefault(item.key, []).append(window)
                    targeted.setdefault(item.key, (entity, []))[1].append(str(entry["mutation"]))
            continue
        mutation = entry.get("mutation")
        if mutation in OPENING_MUTATIONS:
            opened.update(keys)
            continue
        if mutation not in _KEYED_MUTATIONS:
            continue
        if any(key not in opened for key in keys):
            needed.add(entity.canonical_name)
    deferred = {
        key: _uncovered_target_parts(windows)
        for key, windows in coverage.items()
        if not binds_from_stated_start(case, *targeted[key])
    }
    covered = flush_coverage_reads(case, settled, deferred)
    return len(needed) + len(acquired) + covered


# --- the coverage reads one flush makes ------------------------------------------

# The corpus ceiling on how many consecutive deferred writes one acquisition span
# shares coverage reads across (`m-unit-work` *Shared coverage acquisition*), and
# on how many uncovered parts one coverage read names (`m-sql` *Requested ranges*).
# Each bound is the implementation's own; cases stay beneath these, so a derived
# count holds under any implementation's bound at or above what a case reaches.
_ACQUISITION_SPAN_WRITES = 32
_COVERAGE_READ_PARTS = 64

_ASSIGNING_MUTATIONS = ("amend", "replace", "amendUntil", "replaceUntil")


class OrderFacts(NamedTuple):
    """What a write's Entity declares that may order it after another object's
    write (`m-unit-work` *Authored write order*): whether it is Non-Temporal,
    whether it declares any relationship, and the unique keys it declares or
    inherits."""

    non_temporal: bool = False
    holds_references: bool = False
    unique_keys: frozenset[str] = frozenset()


def order_facts(entity: Entity) -> OrderFacts:
    """The facts of ``entity`` that may order its writes after other objects'."""
    facts = entity.runtime_facts
    return OrderFacts(
        non_temporal=not entity.is_temporal,
        holds_references=bool(entity.relationships or facts.get("relationships")),
        unique_keys=frozenset(
            str(index["name"])
            for index in (facts.get("indices") or [])
            if index.get("unique", False)
        ),
    )


_NO_ORDER_FACTS = OrderFacts()


class SettledObject(NamedTuple):
    """One object a unit's entry writes, as the flush that settles it places it:
    the object, its canonical Entity, the write kind the entry states, the
    ``(validFrom, until)`` region it states it over, and its Entity's
    :class:`OrderFacts`."""

    key: tuple[str, tuple[Any, ...]]
    entity: str
    phase: str
    region: tuple[Any, Any] = (None, None)
    facts: OrderFacts = _NO_ORDER_FACTS


def settled_object(
    key: tuple[str, tuple[Any, ...]],
    mutation: str,
    region: tuple[Any, Any] = (None, None),
    facts: OrderFacts = _NO_ORDER_FACTS,
) -> SettledObject:
    """``key`` written by one entry of ``mutation`` over ``region``, in the
    write kind that entry alone would give it (`m-unit-work` *Write batches*):
    an opening is an insertion, an assignment an update, anything else a
    deletion. The region's bounds become instants, so two spellings of one
    bound state one region."""
    if mutation in OPENING_MUTATIONS:
        phase = "insert"
    elif mutation in _ASSIGNING_MUTATIONS:
        phase = "update"
    else:
        phase = "delete"
    first, last = region
    return SettledObject(key, key[0], phase, (window_instant(first), window_instant(last)), facts)


def binds_from_stated_start(case: Case, entity: Entity, mutations: Iterable[str]) -> bool:
    """Whether target writes of one ``entity`` object stating ``mutations``
    together need no cell of its current row but the key and Transaction-Time
    start their callers state, so the object's write settles at planning from
    that start and reads nothing (`m-temporal-write` *A target write*): under
    Optimistic, on an Entity without Valid Time, where they compose to a write
    opening no successor. One destruction among them is that composition, since
    it supersedes the assignments before it and refuses those after it
    (`m-unit-work` *Observed-State Coalescing*)."""
    return (
        case.concurrency_mode == "optimistic"
        and entity.is_temporal
        and not any(axis.get("dimension") == "valid-time" for axis in entity.temporal_runtime_axes)
        and any(mutation not in _ASSIGNING_MUTATIONS for mutation in mutations)
    )


def assigns_nothing(entity: Entity, entry: Mapping[str, Any]) -> bool:
    """Whether ``entry`` is the empty write: an amendment naming nothing beside
    its key, which is dropped once validated and settles nothing (`m-unit-work`
    *Target writes*)."""
    if entry.get("mutation") not in ("amend", "amendUntil"):
        return False
    keyed = {a["name"] for a in entity.attributes if a.get("primaryKey")}
    return all(
        set(row) <= keyed | {_VERSION_OBSERVATION_KEY} for row in write_entry_rows(entry) or [{}]
    )


def _settled_objects(
    entity: Entity, entry: dict[str, Any], keys: list[tuple[str, tuple[Any, ...]]]
) -> list[SettledObject]:
    if assigns_nothing(entity, entry):
        return []
    region = (entry.get("validFrom"), entry.get("until"))
    facts = order_facts(entity)
    return [settled_object(key, str(entry.get("mutation")), region, facts) for key in keys]


_ObjectKey = tuple[str, tuple[Any, ...]]


def flush_coverage_reads(
    case: Case,
    settled: list[SettledObject],
    deferred: dict[_ObjectKey, int],
) -> int:
    """The coverage reads one flush makes for ``settled``, the objects its
    entries write in authored order (`m-case-format` *Resolving reads a write
    owes*).

    ``deferred`` maps each object whose write defers to the uncovered parts it
    reads: one per uncovered Valid-Time interval, and one for a
    Transaction-Time-Only object's current row (`m-sql` *Requested ranges*).
    Objects coalesce at their first entry, and each in authored order joins the
    earliest batch of its Entity and write kind at or after the last batch
    holding a write it follows (`m-unit-work` *Write batches*). Consecutive
    deferred objects of one batch share reads in runs up to the corpus ceiling,
    whatever their temporal shape, each run owing one read per ceiling of
    parts, rounded up; any other write of the batch, or its end, ends a run.

    The harness reads which writes follow which only from object identity; the
    references and unique keys that also order them stay unmodelled. Where two
    deferred objects could share, a count those would change is refused rather
    than guessed: one that differs once every write any of them may order is
    taken to be ordered, an object whose entries another object's interrupts,
    or an object both assigned and destroyed over different regions.
    """
    objects, undecided = _coalesced(settled)
    if not _shares_any(objects, deferred, undecided):
        return _batched_reads(_placed(objects, _barrier_only), deferred)
    _refuse_undecided_placement(case, settled, objects, undecided)
    reads = _batched_reads(_placed(objects, _barrier_only), deferred)
    if reads != _batched_reads(_placed(objects, _may_follow), deferred):
        raise CaseFailure(
            f"{case.path.name}: a flush writing objects that may share coverage reads "
            f"orders some of them after another object's write only where a reference "
            f"or unique key it assigns says so; the reference count does not model "
            f"which, so it does not decide their batches."
        )
    return reads


def _statements(parts: int) -> int:
    return -(-parts // _COVERAGE_READ_PARTS)


def _barrier_only(earlier: SettledObject, later: SettledObject) -> bool:
    """Whether ``later`` follows ``earlier`` by what the harness knows: a
    predicate-selected write, which names no object, flushes all preceding work
    and starts the next after it."""
    return not earlier.entity or not later.entity


def _may_follow(earlier: SettledObject, later: SettledObject) -> bool:
    """Whether some value ``later`` assigns may order it after ``earlier``
    (`m-unit-work` *Authored write order*), taking every reference an Entity
    declares, and every member of each unique key, to be assigned."""
    if _barrier_only(earlier, later):
        return True
    inserts_referenced = (
        earlier.phase == "insert"
        and earlier.facts.non_temporal
        and later.phase != "delete"
        and later.facts.holds_references
    )
    removes_reference = (
        earlier.phase != "insert"
        and earlier.facts.holds_references
        and later.phase == "delete"
        and later.facts.non_temporal
    )
    releases_taken = earlier.phase != "insert" and bool(
        earlier.facts.unique_keys & later.facts.unique_keys
    )
    return inserts_referenced or removes_reference or releases_taken


def _placed(
    objects: list[SettledObject], follows: Callable[[SettledObject, SettledObject], bool]
) -> list[list[SettledObject]]:
    """The batches ``objects`` form in authored order, each joining the earliest
    batch of its Entity and kind no earlier than the last holding an object it
    ``follows``; a predicate-selected write is a batch of its own."""
    batches: list[list[SettledObject]] = []
    for item in objects:
        floor = max(
            (
                index
                for index, batch in enumerate(batches)
                if any(follows(earlier, item) for earlier in batch)
            ),
            default=0,
        )
        joined = next(
            (
                batch
                for batch in batches[floor:]
                if item.entity and (batch[0].entity, batch[0].phase) == (item.entity, item.phase)
            ),
            None,
        )
        if joined is None:
            batches.append([item])
        else:
            joined.append(item)
    return batches


def _batched_reads(batches: list[list[SettledObject]], deferred: dict[_ObjectKey, int]) -> int:
    reads = 0
    for batch in batches:
        members = 0
        parts = 0
        for item in batch:
            owed = deferred.get(item.key)
            if owed is None or members == _ACQUISITION_SPAN_WRITES:
                reads += _statements(parts)
                members, parts = 0, 0
            if owed is None:
                continue
            members += 1
            parts += owed
        reads += _statements(parts)
    return reads


def _coalesced(
    settled: list[SettledObject],
) -> tuple[list[SettledObject], frozenset[_ObjectKey]]:
    """One entry per object, at its first entry, in the kind its composed write
    settles as (`m-unit-work` *Observed-State Coalescing*), beside the objects
    whose kind no rule decides.

    An insertion composes what follows it. A destruction supersedes the
    assignments it shares one region with, so it settles as a deletion; one
    composed with assignments of other regions settles as a kind the contract
    leaves to the planner, and is counted as a deletion only where nothing could
    share with it."""
    entries: dict[_ObjectKey, list[SettledObject]] = {}
    for item in settled:
        entries.setdefault(item.key, []).append(item)
    objects: list[SettledObject] = []
    undecided: set[_ObjectKey] = set()
    for key, items in entries.items():
        phases = {item.phase for item in items}
        if "insert" in phases:
            phase = "insert"
        elif len(phases) == 1:
            (phase,) = phases
        else:
            phase = "delete"
            if len({item.region for item in items}) > 1:
                undecided.add(key)
        objects.append(items[0]._replace(phase=phase))
    return objects, frozenset(undecided)


def _shares_any(
    objects: list[SettledObject],
    deferred: dict[_ObjectKey, int],
    undecided: frozenset[_ObjectKey],
) -> bool:
    candidates: dict[tuple[str, str], int] = {}
    for item in objects:
        if item.key in deferred:
            phases = ("update", "delete") if item.key in undecided else (item.phase,)
            for phase in phases:
                group = (item.entity, phase)
                candidates[group] = candidates.get(group, 0) + 1
    return any(count > 1 for count in candidates.values())


def _refuse_undecided_placement(
    case: Case,
    settled: list[SettledObject],
    objects: list[SettledObject],
    undecided: frozenset[_ObjectKey],
) -> None:
    for item in objects:
        if item.key in undecided:
            raise CaseFailure(
                f"{case.path.name}: object {item.key} is both assigned and destroyed over "
                f"different regions, beside objects that may share coverage reads; the "
                f"reference count does not decide which kind its composed write settles as."
            )
    seen: list[_ObjectKey] = []
    for item in settled:
        if item.key in seen and seen[-1] != item.key:
            raise CaseFailure(
                f"{case.path.name}: object {item.key} is written again after another "
                f"object, beside objects that may share coverage reads; the reference "
                f"count does not decide where its writes settle."
            )
        seen.append(item.key)


class _TargetWindow(NamedTuple):
    """A temporal target entry's requested Valid-Time window — ``None``
    on a Transaction-Time-Only object — and what its acquisition holds of it:
    ``None`` where it acquired nothing or the history does not tell,
    ``_WHOLE`` for a Transaction-Time-Only object's one current row."""

    requested: tuple[Any, Any] | None
    held: tuple[Any, Any] | object | None


_WHOLE = object()


def _target_window(
    entity: Entity,
    entry: dict[str, Any],
    acquires: bool,
    acquired_start: AcquiredStart | None,
) -> _TargetWindow:
    if not any(axis.get("dimension") == "valid-time" for axis in entity.temporal_runtime_axes):
        return _TargetWindow(None, _WHOLE if acquires else None)
    requested = (entry.get("validFrom"), entry.get("until"))
    held = acquired_start(entry) if acquires and acquired_start is not None else None
    return _TargetWindow(requested, held)


def _uncovered_target_parts(windows: list[_TargetWindow]) -> int:
    """How many parts of the window one object's target entries reach together
    its flush reads: none where its acquisitions hold it all, one where any
    acquisition's rows are unknown or an object has no Valid Time to split."""
    if any(window.held is _WHOLE for window in windows):
        return 0
    if any(window.held is None for window in windows) or not any(
        window.requested for window in windows
    ):
        return 1
    start = min(window_instant(window.requested[0]) for window in windows if window.requested)
    end = max(window_instant(window.requested[1]) for window in windows if window.requested)
    held = [
        (window_instant(first), window_instant(last))
        for first, last in (window.held for window in windows if isinstance(window.held, tuple))
    ]
    return uncovered_parts([(start, end)], held)


def uncovered_parts(
    requested: list[tuple[dt.datetime, dt.datetime]], held: list[tuple[dt.datetime, dt.datetime]]
) -> int:
    """How many disjoint, non-adjacent parts of ``requested``'s union no
    ``held`` interval covers — the parts one coverage read names (`m-sql`
    *Requested ranges*). Bounds are half-open and compare as instants."""
    parts = 0
    covered = sorted(held)
    for start, end in _union(requested):
        cursor = start
        for first, last in covered:
            if last <= cursor or first >= end:
                continue
            if first > cursor:
                parts += 1
            cursor = max(cursor, last)
            if cursor >= end:
                break
        if cursor < end:
            parts += 1
    return parts


def _union(
    intervals: list[tuple[dt.datetime, dt.datetime]],
) -> list[tuple[dt.datetime, dt.datetime]]:
    merged: list[tuple[dt.datetime, dt.datetime]] = []
    for start, end in sorted(intervals):
        if merged and start <= merged[-1][1]:
            merged[-1] = (merged[-1][0], max(merged[-1][1], end))
        else:
            merged.append((start, end))
    return merged


_OPEN: dt.datetime = dt.datetime.max.replace(tzinfo=dt.UTC)


def window_instant(value: Any) -> dt.datetime:
    """A window bound as an instant, ``None`` or ``infinity`` as the open one."""
    if value is None or value == "infinity":
        return _OPEN
    if isinstance(value, dt.datetime):
        return value
    return dt.datetime.fromisoformat(str(value))


def _acquires(case: Case, entity: Entity) -> bool:
    """Whether a target write of ``entity`` acquires its row: under the
    Locking strategy, which a ``locking`` preference imposes and an unversioned
    Non-Temporal target always takes."""
    return case.concurrency_mode == "locking" or (
        version_column(entity) is None and not entity.is_temporal
    )


# --- the framework-derived columns a write gates and routes on -------------------


def version_column(entity: Entity) -> str | None:
    """The physical column of an entity's explicit optimistic-lock version, or None.

    A VERSIONED entity carries an attribute-level ``optimisticLocking: true`` version
    (m-concurrency); the value advance (``initial 1`` / ``observed + 1``) and gate are DERIVED,
    so the column never appears in the neutral write input (①). A temporal entity
    locks via its Transaction-Time ``in_z`` timestamp and declares no such attribute.
    """
    for attribute in entity.attributes:
        if attribute.get("optimisticLocking"):
            return attribute["column"]
    return None


def tag(entity: Entity) -> tuple[str, Any] | None:
    """The (column, value) a table-per-hierarchy INSERT writes, or None (m-inheritance).

    A TABLE-PER-HIERARCHY concrete subtype maps to a shared table discriminated by
    the root's ``tag`` column; the value THIS subtype's rows carry is its
    ``tagValue``. On a write that column is FRAMEWORK-DERIVED — set from the declared
    ``tagValue``, never carried in the neutral write input (①), exactly as the version
    column's advance is derived. A TABLE-PER-CONCRETE-SUBTYPE subtype has its own
    table and no tag (``tagValue`` is absent, m-inheritance), so this returns
    ``None`` and the write is an ordinary single-table write. The concrete subtype's
    flattened definition (:func:`inheritance.resolve_effective_definition`) carries
    both the resolved root ``tag`` column and the subtype's own ``tagValue``.
    """
    return tag_of(entity.runtime_facts)


# --- classifying one neutral write row against its entity ------------------------


def _observation_refusal(entity: Entity, mutation: str) -> str | None:
    """Why a write row against *entity* under *mutation* may not spell the reserved
    ``observedVersion`` control key — ``None`` when that pair is the ONE the case
    vocabulary entitles to spell it.

    This is the whole licensing rule `m-unit-work`'s "Absence is structural"
    states, restated by the case schema's own ``observedVersion`` prose ("absent
    on a versioned insert and on a non-versioned write"), and it is TOTAL over
    every (target, mutation) pair a case can author. A VERSIONED, NON-TEMPORAL
    update or delete may spell the key; nothing else may:

    - a TEMPORAL target's write observes a whole predecessor MILESTONE, which no
      flat row cell can name;
    - an INSERT opens a row rather than writing against one, so an observed
      version names a milestone that does not yet exist;
    - an UNVERSIONED non-temporal target has no version to observe, so an
      observed version on it is evidence about nothing.

    Deciding it HERE, at the one seam every ① row is classified through, is what
    keeps the neutral grader's table the same table the conformance engine
    enforces: a consumer that merely ignores the value it was handed accepts a
    case the engine refuses, and the two implementations then disagree about
    which cases the corpus even admits.
    """
    if entity.is_temporal:
        return (
            f"a temporal row spells no {_VERSION_OBSERVATION_KEY!r} (m-unit-work: a temporal "
            f"write observes a whole predecessor milestone, which no flat row cell can name)"
        )
    if mutation in OPENING_MUTATIONS:
        return (
            f"an insert row spells no {_VERSION_OBSERVATION_KEY!r} (m-unit-work: inserts have "
            f"no observation — an observed version names the milestone a write against an "
            f"EXISTING row observed)"
        )
    if version_column(entity) is None:
        return (
            f"an unversioned row spells no {_VERSION_OBSERVATION_KEY!r} (m-unit-work: "
            f"unversioned Non-Temporal writes have no observation — there is no observed "
            f"version for it to name)"
        )
    return None


def classify_write_row(
    case: Case, entity: Entity, row: dict[str, Any], *, mutation: str, opening: bool
) -> tuple[dict[str, Any], Any, dict[str, Any], Any]:
    """Classify a flat attribute-named ① row against *entity*'s metamodel.

    Mirrors the fixture loader's attribute→column resolution. Every key is either
    the reserved control key ``observedVersion`` — admitted only where
    :func:`_observation_refusal` entitles this (*entity*, *mutation*) pair to
    spell it, so an unobservable row is refused HERE rather than accepted and
    discarded by whichever consumer has no use for it — an ENTITY ATTRIBUTE name,
    or a
    top-level VALUE-OBJECT name (a bad key raises :class:`CaseFailure`, so the
    neutral input can't silently name a non-member); the primary-key attribute's
    value is split into the pk, every other attribute AND every value object into
    the domain ``set`` — all keyed by physical column. A value object resolves to
    its single structured-document column and its value is the WHOLE document
    (m-value-object): it binds atomically as one document value at its Document-tier
    slot, never decomposed into path-level binds.

    A value object's ① value is the occurrence's neutral write input, so it is
    ENCODED here (``document_codec``) rather than taken as the document. That is what
    makes the golden bind graded rather than trusted: the harness derives the document
    a conforming writer must produce from the case's own member values, and
    :func:`assert_write_values` compares it to the authored bind — so a leaf spelled
    any other way fails the case instead of surviving it. A scalar attribute's literal
    is encoded the same way at its declared type; a temporal end column's ``infinity``
    is no literal and binds as authored. An OPENING statement
    additionally binds every `many` occurrence's column whether ① names it or not:
    absence and the empty array are one logical zero state (m-value-object).

    Under Relational Document Layout the members the layout moved inside the shared
    Structured Column resolve to THAT one column rather than to columns of their own,
    and their derived value depends on what the statement does with them: an opening
    statement writes the whole document, so they are composed into it here, while a
    revising one patches only the paths its own row names and takes them from
    those assignments instead. ``opening`` is therefore the caller's
    answer, from the step's own mutation, and never inferred from the row.
    """
    pk_columns = {a["column"] for a in entity.attributes if a.get("primaryKey")}
    layout_document = case.model.storage_layout.document(entity.canonical_name)
    document_column, resident = layout_document.column, layout_document.members
    resident_columns = {member.column for member in resident}
    columns: dict[str, Any] = {}
    set_columns: dict[str, Any] = {}
    pk_value: Any = None
    observed_version: Any = None
    for key, value in row.items():
        if key in _MILESTONE_COORDINATE_KEYS:
            raise CaseFailure(
                f"{case.path.name}: {entity.name} {mutation!r}: a write row spells no {key!r} "
                f"(m-case-format: a writeRow reserves {_VERSION_OBSERVATION_KEY!r} alone and "
                f"every other key names an entity member — a temporal write observes a whole "
                f"predecessor milestone, which no row cell can name)"
            )
        if key == _VERSION_OBSERVATION_KEY:
            refusal = _observation_refusal(entity, mutation)
            if refusal is not None:
                raise CaseFailure(f"{case.path.name}: {entity.name} {mutation!r}: {refusal}")
            observed_version = value
            continue
        column, value = _member_column(case, entity, key, value, resident_columns)
        if column in resident_columns:
            continue  # the Structured Column carries it; composed below
        columns[column] = value
        if column in pk_columns:
            pk_value = value
        else:
            set_columns[column] = value
    if opening:
        unnamed_many = _unnamed_many_columns(entity, row, resident_columns)
        columns.update(unnamed_many)
        set_columns.update(unnamed_many)
    if document_column and opening:
        # The Structured Column binds on EVERY opening statement, including one for
        # an Entity whose members are all direct: it is `NOT NULL` and every governed
        # row carries a document, the empty object included (m-storage-layout).
        document = _entity_document(entity, resident, row)
        columns[document_column] = document
        set_columns[document_column] = document
    return columns, pk_value, set_columns, observed_version


def _member_column(
    case: Case, entity: Entity, key: str, value: Any, resident_columns: set[str]
) -> tuple[str, Any]:
    """The physical column a ① row key names, and the value it binds there."""
    try:
        attribute = entity.attribute_by_name(key)
    except KeyError:
        pass
    else:
        column = attribute["column"]
        if column in resident_columns:
            return column, value
        if is_scalar_collection(attribute):
            return column, encode_collection(attribute["type"], value)
        if not _literal_scalar(entity, column, value):
            return column, value
        return column, encode_leaf(attribute["type"], value)
    # Not an attribute — a value object binds as ONE document at its
    # Document-tier slot (m-value-object); the neutral input names it
    # like a scalar attribute and its value is the whole document.
    try:
        value_object = entity.value_object_by_name(key)
    except KeyError as exc:
        raise CaseFailure(
            f"{case.path.name}: writeSequence row key {key!r} is not an attribute "
            f"or value object of {entity.name} — the neutral write input speaks "
            f"ATTRIBUTE / value-object names, not columns."
        ) from exc
    column = value_object["column"]
    if column in resident_columns:
        return column, value
    return column, encode_document(value_object, value)


def _literal_scalar(entity: Entity, column: str, value: Any) -> bool:
    """Whether a scalar attribute's ① value is a literal of its declared type, rather
    than a temporal end column's open bound."""
    end_columns = {axis["end_column"] for axis in entity.temporal_runtime_axes}
    return not (value == "infinity" and column in end_columns)


def _unnamed_many_columns(
    entity: Entity, row: dict[str, Any], resident_columns: set[str]
) -> dict[str, Any]:
    """The zero state each unnamed `many` member with a Column of its own binds.

    Such a member — a `many` occurrence or a scalar collection — binds on every
    opening statement whether or not the row names it: absence and the empty
    array are one logical zero state, so an unnamed `many` stores `[]`
    (m-value-object, m-document-codec) — the same answer the codec composes for
    one inside a document.
    """
    zero: dict[str, Any] = {
        attribute["column"]: []
        for attribute in entity.attributes
        if is_scalar_collection(attribute)
        and attribute["column"] not in resident_columns
        and attribute["name"] not in row
    }
    zero.update(
        {
            value_object["column"]: encode_document(value_object, [])
            for value_object in entity.value_objects
            if value_object.get("multiplicity", "one") == "many"
            and value_object["column"] not in resident_columns
            and value_object["name"] not in row
        }
    )
    return zero


def _entity_document(
    entity: Entity, resident: tuple[DocumentMember, ...], row: dict[str, Any]
) -> dict[str, Any]:
    """The complete Structured Column document one opening ① row implies.

    Composed over EVERY document-resident member rather than only the named ones,
    because presence is the codec's classification: an omitted key stays absent, an
    authored null becomes JSON null, and a ``many`` occurrence always contributes its
    array. Members are emitted in canonical placement order — every attribute, then
    every occurrence — so one set of member values yields exactly one document.
    """
    document: dict[str, Any] = {}
    for member in resident:
        name = member.name
        if member.type_spelling is None:
            occurrence = entity.value_object_by_name(name)
            if name in row:
                document[name] = encode_document(occurrence, row[name])
            elif occurrence.get("multiplicity", "one") == "many":
                document[name] = []
            continue
        if member.many:
            document[name] = encode_collection(member.type_spelling, row.get(name))
        elif name in row:
            document[name] = encode_leaf(member.type_spelling, row[name])
    return document


# --- the address a milestone close carries ---------------------------------------


def _as_of_axes(entity: Entity) -> list[dict[str, Any]]:
    """*entity*'s As-Of Axes in canonical dimension rank (Valid Time first)."""
    return sorted(
        entity.temporal_runtime_axes,
        key=lambda axis: TEMPORAL_DIMENSION_RANK[axis["dimension"]],
    )


def close_address_binds(case: Case, entity: Entity, pk: Any, valid_end: Any) -> list[Any]:
    """The binds a milestone close's ADDRESS carries, in rendered predicate order.

    A close addresses the ONE stored milestone it means to close, and that address is
    identical in both concurrency modes: the primary key, the table-per-hierarchy tag
    GUARD that rides the identity predicates right after it (m-inheritance), then one
    exclusive upper bound PER As-Of Axis in canonical dimension rank. The
    Transaction-Time end is invariantly the open bound, because only a
    Transaction-Time-current milestone is closable; the Valid-Time end is the observed
    rectangle's OWN end, which may be finite — a key plus the open Transaction-Time
    bound alone would select every disjoint current rectangle of that key
    (`m-temporal-write`). An optimistic gate is appended AFTER the address, never woven
    into it.
    """
    discriminator = tag(entity)
    binds: list[Any] = [pk] if discriminator is None else [pk, discriminator[1]]
    for axis in _as_of_axes(entity):
        if axis["dimension"] != "valid-time":
            binds.append(axis.get("infinity", "infinity"))
            continue
        if valid_end is None:
            raise CaseFailure(
                f"{case.path.name}: a Bitemporal close of {entity.name} carries no observed "
                f"Valid-Time end — the address needs one exclusive upper bound per As-Of "
                f"Axis, and only the Transaction-Time one is invariant."
            )
        binds.append(valid_end)
    return binds


def address_valid_end(entity: Entity, statement: str, binds: list[Any]) -> Any:
    """The Valid-Time end an existing-row *statement* of *entity* addresses, read
    where :func:`close_address_binds` places it, or ``None`` where *entity* has no
    Valid Time or the statement binds none there."""
    dimensions = [axis["dimension"] for axis in _as_of_axes(entity)]
    offset = _predicate_bind_offset(statement)
    if "valid-time" not in dimensions or offset is None:
        return None
    position = offset + (1 if tag(entity) is None else 2) + dimensions.index("valid-time")
    return binds[position] if position < len(binds) else None


# --- reading a rendered golden statement apart -----------------------------------


def is_existing_row_statement(statement: str) -> bool:
    """True for an existing-row write (UPDATE / DELETE), False for an INSERT.

    A table-per-hierarchy existing-row statement carries the tag guard; an INSERT
    derives the tag COLUMN instead. This classifies by the leading verb so it covers
    the milestone TEMPORAL closes / inactivations (an ``update <table> set out_z = ?
    …``, m-temporal-write) alongside the plain non-temporal
    ``update`` / ``delete`` — both are existing-row writes that MUST carry the guard,
    while the chained milestone INSERTs are not.
    """
    head = statement.lstrip().lower()
    return head.startswith("update ") or head.startswith("delete ")


def parse_insert_columns(case: Case, statement: str) -> list[str]:
    """The columns an INSERT names: the parenthesised list following its target table.

    Read through :func:`_sql_scan` for the same reason its `set`-clause sibling is: a
    quoted identifier may itself carry a bracket or a comma, and neither is syntax
    there.
    """
    columns = _insert_column_list(statement)
    if columns is None:
        raise CaseFailure(
            f"{case.path.name}: could not parse the INSERT column list from golden {statement!r}."
        )
    return [column.strip() for column in _top_level_commas(columns)]


def _insert_column_list(statement: str) -> str | None:
    """The text between the parentheses that follow an INSERT's target table, or
    ``None`` when the statement is not an INSERT or opens no such list."""
    if not _keyword_at(statement.lstrip().lower(), 0, "insert"):
        return None
    opened: int | None = None
    for index, char, depth in _sql_scan(statement):
        if char == "(" and depth == 1 and opened is None:
            opened = index + 1
        elif char == ")" and depth == 0 and opened is not None:
            return statement[opened:index]
    return None


def insert_value_rows(case: Case, statement: str, binds: list[Any]) -> list[list[Any]]:
    """An INSERT's binds, one list per row it writes, in row order.

    A multi-row INSERT carries several rows — a batched insert (`m-unit-work`)
    and a run of single-entry inserts sharing one statement (`m-sql` *Requested
    ranges* and *Batched insert / update*) alike — so a row's binds are found from
    the statement's own shape rather than by assuming one row per statement. A
    `VALUES` INSERT binds one tuple per row, found by counting each tuple's own
    placeholders, read through :func:`_sql_scan` so neither a bracket nor a `?`
    inside a quoted identifier or a string literal is taken for syntax. A
    PostgreSQL column-array INSERT binds one array per column instead, and its
    row ``i`` is element ``i`` of every array.
    """
    values = _values_clause(statement)
    if values is None:
        try:
            aligned = column_array_rows(statement, binds)
        except ColumnArrayShapeError as exc:
            raise CaseFailure(
                f"{case.path.name}: the column-array golden INSERT {statement!r} {exc}."
            ) from exc
        if aligned is not None:
            return aligned
        raise CaseFailure(
            f"{case.path.name}: could not find the VALUES tuples or column arrays of golden "
            f"INSERT {statement!r}."
        )
    widths = _tuple_widths(values)
    if sum(widths) != len(binds):
        raise CaseFailure(
            f"{case.path.name}: golden INSERT {statement!r} renders {sum(widths)} "
            f"placeholder(s) across {len(widths)} value tuple(s) but carries {len(binds)} bind(s)."
        )
    rows: list[list[Any]] = []
    start = 0
    for width in widths:
        rows.append(binds[start : start + width])
        start += width
    return rows


def _values_clause(statement: str) -> str | None:
    """What follows an INSERT's own top-level `values` keyword, or ``None`` where
    the statement is no INSERT naming its columns or renders no such keyword."""
    if _insert_column_list(statement) is None:
        return None
    lowered = statement.lower()
    for index, _char, depth in _sql_scan(statement):
        if depth == 0 and _keyword_at(lowered, index, "values"):
            return statement[index:]
    return None


def _tuple_widths(values: str) -> list[int]:
    """How many placeholders each top-level parenthesised tuple of *values* holds."""
    widths: list[int] = []
    current: int | None = None
    for _index, char, depth in _sql_scan(values):
        if char == "(" and depth == 1:
            current = 0
        elif char == ")" and depth == 0 and current is not None:
            widths.append(current)
            current = None
        elif char == "?" and current is not None:
            current += 1
    return widths


def write_column_order(case: Case, entity: Entity) -> tuple[str, ...]:
    """The Table-Layout Columns a row-owning *entity* writes, in canonical order.

    Every golden write-shape check reads its column sequence here, so the
    independently compiled layout — not a second effective-definition walk — is
    what the authored DML is graded against.
    """
    view = case.model.storage_layout.entity(entity.canonical_name)
    if view is None:
        raise CaseFailure(
            f"{case.path.name}: {entity.name} owns no rows, so it has no Table Layout to "
            f"write through."
        )
    return tuple(slot.column for slot in view.columns)


def golden_set_columns(case: Case, statement: str) -> list[str]:
    """The columns a golden UPDATE assigns, refusing a statement that assigns none.

    The write lanes reach this having already decided the step emits an UPDATE, so
    a statement with no `set` clause is an unparseable golden rather than the
    ordinary "assigns nothing" answer :func:`write_plan.parse_set_columns` gives a
    caller that has not.
    """
    columns = parse_set_columns(statement)
    if columns is None:
        raise CaseFailure(
            f"{case.path.name}: could not parse the SET clause from golden {statement!r}."
        )
    return columns


def parse_set_columns(statement: str) -> list[str] | None:
    """The columns an UPDATE assigns, in the order its `set` clause renders them, or
    ``None`` when the statement carries no `set` clause at all.

    Assignment order IS bind order, so a caller reading the value bound to one
    column finds it at that column's own position. A DELETE and an INSERT assign
    nothing and answer ``None``; whether reaching one is a defect belongs to the
    caller that knows which verb its lane expected.
    """
    clause = _set_clause(statement)
    if clause is None:
        return None
    return [_assigned_column(piece) for piece in _top_level_commas(clause)]


def _predicate_bind_offset(statement: str) -> int | None:
    """How many binds precede the outer predicate's own first placeholder, or None
    when the statement carries no outer predicate.

    Scanned through :func:`_sql_scan` for the reason every reader that takes a
    golden apart by position is: a `?` inside a string literal binds nothing, and a
    `where` inside a quoted identifier or a subquery opens no predicate of this
    statement's own.
    """
    lowered = statement.lower()
    preceding = 0
    for position, char, depth in _sql_scan(statement):
        if depth == 0 and _keyword_at(lowered, position, "where"):
            return preceding
        if char == "?":
            preceding += 1
    return None


def _sql_scan(sql: str) -> Iterator[tuple[int, str, int]]:
    """Each character of *sql* OUTSIDE a quoted identifier or string literal, with
    its index and its bracket depth.

    Every reader that takes a golden statement apart by COLUMN goes through here —
    an INSERT's column list, an UPDATE's `set` clause, its assignments, and each
    assignment's own `=` — because a column name is any nonempty string and a
    dialect quotes one that is reserved or otherwise non-simple (`m-dialect`): a
    comma, a bracket, an `=`, and the word `where` can each sit inside an
    identifier, and none of them is syntax there.
    """
    quote = ""
    depth = 0
    for index, char in enumerate(sql):
        if quote:
            if char == quote:
                quote = ""
            continue
        if char in "\"`'":
            quote = char
            continue
        if char == "(":
            depth += 1
        elif char == ")":
            depth -= 1
        yield index, char, depth


def _keyword_at(lowered: str, index: int, keyword: str) -> bool:
    """Whether *keyword* occupies a whole word at *index* of a lowercased statement."""
    if not lowered.startswith(keyword, index):
        return False
    before = lowered[index - 1] if index else " "
    after = lowered[index + len(keyword) :][:1] or " "
    return not _word_char(before) and not _word_char(after)


def _word_char(char: str) -> bool:
    return char.isalnum() or char == "_"


def _set_clause(statement: str) -> str | None:
    """An UPDATE's `set` clause: what sits between its own `set` and `where` keywords.

    Both delimiters are read at bracket depth zero and outside quotes, so neither a
    subquery's own keyword nor a column named `set` or `where` — legal, and quoted
    for exactly that reason — delimits the clause.
    """
    lowered = statement.lower()
    start: int | None = None
    for index, _char, depth in _sql_scan(statement):
        if depth:
            continue
        if start is None:
            if _keyword_at(lowered, index, "set"):
                start = index + len("set")
        elif _keyword_at(lowered, index, "where"):
            return statement[start:index].strip()
    return None


def _assigned_column(assignment: str) -> str:
    """The column one `set` term names: what sits left of its own top-level `=`."""
    for index, char, depth in _sql_scan(assignment):
        if char == "=" and depth == 0:
            return assignment[:index].strip()
    return assignment.strip()


def _top_level_commas(clause: str) -> list[str]:
    """*clause* split on the commas that separate its assignments.

    A `set` term's right-hand side may itself be a call taking commas — the
    document mutation expression is one N-pair `json_set` on MariaDB
    (m-dialect) — so only a comma at bracket depth
    zero ends an assignment. A comma inside a quoted identifier or a string literal
    ends nothing at all: `set "payload,archive" = ?` is one assignment, not two.
    """
    parts: list[str] = []
    start = 0
    for index, char, depth in _sql_scan(clause):
        if char == "," and depth == 0:
            parts.append(clause[start:index])
            start = index + 1
    parts.append(clause[start:])
    return parts


# --- the write grammar every predicate fact is projected out of ------------------


def _dml_target(statement: str, dialect: str) -> exp.Table | None:
    """The table reference *statement* names its target table with, or None when it
    is no table-targeting DML for *dialect*.

    The one reader of WHICH TABLE a write lands in, covering the ``INSERT`` that
    :func:`_existing_row_write` does not: table-per-concrete-subtype routing asks it of
    every statement a write emits, because there the table IS the concrete subtype
    (`m-inheritance`). Taken from the parse so the identifier keeps its own quoting,
    which is what decides whether the spelling is the model's table (:func:`physical_table_of`) —
    a reserved or otherwise non-simple physical name is rendered QUOTED (`m-dialect`).
    """
    with contextlib.suppress(sqlglot.ParseError):
        return _dml_target_of(sqlglot.parse_one(statement, read=sqlglot_dialect(dialect)))
    return None


def _dml_target_of(tree: Expr) -> exp.Table | None:
    """The target-table reference of an already-parsed ``INSERT`` / ``UPDATE`` /
    ``DELETE``, or None for any other statement.

    An ``INSERT`` carries its table inside the column-list schema; the existing-row
    verbs name it directly.
    """
    if not isinstance(tree, (exp.Insert, exp.Update, exp.Delete)):
        return None
    target = tree.this
    if isinstance(target, exp.Schema):
        target = target.this
    if not isinstance(target, exp.Table) or not isinstance(target.this, exp.Identifier):
        return None
    return target


class _ExistingRowWrite(NamedTuple):
    """The outer keyed DML a golden statement is: the reference its ``UPDATE`` /
    ``DELETE`` names the target table with, and its own top-level predicate
    conjuncts."""

    table: exp.Table
    conjuncts: tuple[Expr, ...]
    deletes: bool


def _existing_row_write(statement: str, dialect: str) -> _ExistingRowWrite | None:
    """*statement* read as the existing-row write it is, or None when it is not one.

    The ONE reader of that grammar, which each consumer projects its own fact out of
    — which object the statement addresses (:func:`statement_object`), whether it
    gates on the optimistic version (:func:`has_version_gate`) — so what counts as
    an existing-row write, and what an unparseable or non-DML statement answers,
    is decided in one place for all of them.

    Read through the grammar rather than by pattern, because a reserved physical
    table or column is rendered QUOTED (`m-dialect`), the last ` where ` in the text
    may belong to a subquery, and a subquery's own predicate is a conjunct of the
    inner ``SELECT`` rather than of this one (:func:`_conjuncts`). A statement that
    does not parse for *dialect*, that is not an ``UPDATE`` / ``DELETE`` of a table,
    or that carries no outer predicate is no existing-row write: it addresses no
    object and gates on nothing.
    """
    with contextlib.suppress(sqlglot.ParseError):
        tree = sqlglot.parse_one(statement, read=sqlglot_dialect(dialect))
        if not isinstance(tree, (exp.Update, exp.Delete)):
            return None
        table, where = _dml_target_of(tree), tree.args.get("where")
        if table is not None and isinstance(where, exp.Where):
            return _ExistingRowWrite(
                table, tuple(_conjuncts(where.this)), isinstance(tree, exp.Delete)
            )
    return None


def _conjuncts(predicate: Expr) -> Iterator[Expr]:
    """*predicate*'s own top-level ``AND`` operands, parentheses flattened.

    A subquery yields as ONE opaque operand: its own predicate is a conjunct of the
    inner ``SELECT``, never of this one, which is exactly the distinction a text scan
    cannot make.
    """
    if isinstance(predicate, exp.And):
        yield from _conjuncts(predicate.left)
        yield from _conjuncts(predicate.right)
    elif isinstance(predicate, exp.Paren):
        yield from _conjuncts(predicate.this)
    else:
        yield predicate


def _gates_on(operand: Expr, column: str) -> bool:
    """Whether *operand* is the ``<column> = ?`` equality a gate renders."""
    bound = _bound_equality_identifier(operand)
    return bound is not None and physical_name(bound) == column


def _bound_equality_identifier(operand: Expr) -> exp.Identifier | None:
    """The identifier a ``<column> = ?`` conjunct names its column with, or None for
    any other operand.

    The one predicate shape both a gate and an address are written in, either way
    round, taken from the parse so the identifier keeps its own quoting — which is
    what decides whether the spelling is the model's column (:func:`physical_name`).
    """
    if not isinstance(operand, exp.EQ):
        return None
    left, right = operand.left, operand.right
    if isinstance(right, exp.Column) and isinstance(left, exp.Placeholder):
        left, right = right, left
    if isinstance(left, exp.Column) and isinstance(right, exp.Placeholder):
        return left.this if isinstance(left.this, exp.Identifier) else None
    return None


# --- which object an existing-row statement addresses ----------------------------


@dataclass(frozen=True)
class ObjectAddress:
    """Which object an existing-row statement writes: the target table it names, the
    key column it gates on, and the primary-key value its identity predicate binds.

    Table and key together ARE an Object Key — Entity Identity plus primary-key
    values (`m-unit-work`). Every structural Table has exactly one mapping owner
    (`m-storage-layout`) and object identity normalizes to the inheritance family
    (`m-metamodel`), so a table names ONE Entity Identity: a table-per-hierarchy
    family's shared table names that family, a table-per-concrete-subtype table its
    own subtype, and no two objects share a table and a primary key. Which concrete
    subtype of a shared table a golden claims is the one thing the address cannot
    say, so the settled lane grades it separately
    (:func:`assert_inheritance_write_routing`).

    The table and the key column are ASKED rather than read, and are held in the
    golden's own spelling to make that the only way to ask: quoting is what a
    reserved or otherwise non-simple physical name is rendered with, so whether an
    address is the model's is a question about two renderings rather than about two
    strings, and only :meth:`names_table` / :meth:`names_key_column` answer it.
    """

    _table: exp.Table
    _key_column: exp.Identifier
    key: Any

    def names_table(self, table: PhysicalTable) -> bool:
        """Whether this address's target table is the physical *table*."""
        return physical_table_of(self._table) == table

    def names_key_column(self, declared: str) -> bool:
        """Whether this address's key column is the physical *declared* one."""
        return physical_name(self._key_column) == declared


def statement_object(statement: str, binds: list[Any], dialect: str) -> ObjectAddress | None:
    """The object *statement* addresses, read off the statement's own address, or
    ``None`` when it renders no bound key equality for *dialect*.

    Every existing-row write renders one address shape: the DML names the target
    table and the predicate LEADS with the primary-key equality, which the
    table-per-hierarchy tag guard, the temporal bounds, and the optimistic gate
    then follow in that order (`m-sql`, `m-inheritance`, `m-concurrency`). The key's
    bind is therefore the predicate's first placeholder, and every placeholder
    before it belongs to the `set` clause.
    """
    write = _existing_row_write(statement, dialect)
    key_column = _bound_equality_identifier(write.conjuncts[0]) if write is not None else None
    offset = _predicate_bind_offset(statement)
    if write is None or key_column is None or offset is None or offset >= len(binds):
        return None
    return ObjectAddress(write.table, key_column, binds[offset])


# --- the optimistic gates a write appends to its address -------------------------


def has_version_gate(statement: str, version_col: str, dialect: str) -> bool:
    """True when a versioned write's OUTER predicate gates on the optimistic version.

    The optimistic golden write appends ``and <version> = ?`` to its keyed predicate
    (m-concurrency). Two other places name the same column and are NOT that gate: an
    ``UPDATE``'s own ``SET`` clause, which carries the framework-derived advance in
    BOTH modes, and any nested ``SELECT``'s own ``WHERE`` — which is why the gate is
    projected out of the parsed statement (:func:`_existing_row_write`) rather than
    scanned for. A statement that is no existing-row write carries no gate.
    """
    write = _existing_row_write(statement, dialect)
    return write is not None and any(_gates_on(operand, version_col) for operand in write.conjuncts)


def has_temporal_gate(statement: str, in_z: str, dialect: str) -> bool:
    """True when a milestone close's SQL carries the OPTIMISTIC gate predicate.

    Address and gate are separate facts (`m-temporal-write` "Address and gate are
    separate"): every close renders the same address in either mode, and an optimistic
    one APPENDS the observed Transaction-Time start (``and <in_z> = ?``) last. The gate
    signature is therefore that predicate as the predicate's LAST conjunct, so the
    address's own ``<out_z> = ?`` is never mistaken for it and a close that weaves the
    observed start into the address instead of appending it is reported UNGATED and
    fails on arity rather than passing as a well-formed gated close. A close is then
    never mis-read as gated on the strength of a longer bind row alone, nor on a gate
    predicate that binds anywhere but last.

    The temporal peer of :func:`has_version_gate`, and projected out of the same
    parsed statement (:func:`_existing_row_write`) for the same reasons: a reserved
    physical interval column is rendered QUOTED in the executing dialect's own quote
    character (`m-dialect`), and a nested ``SELECT``'s trailing predicate is a conjunct
    of that query rather than of this one.
    """
    write = _existing_row_write(statement, dialect)
    return write is not None and _gates_on(write.conjuncts[-1], in_z)


def is_milestone_guard_statement(
    statement: str, entity: Entity, table_placed: PhysicalTable, dialect: str
) -> bool:
    """Whether *statement* is exactly the guard that keeps *entity*'s milestone: an
    ``UPDATE`` of its table alone assigning the Transaction-Time start to itself, whose
    predicate is the close address (:func:`close_address_binds`) followed by the
    observed-start gate, every conjunct a bound equality.

    Judged whole because a guard changes no value: neither the table state nor its
    affected count can tell an incomplete address from the complete one. With no
    source but the target table, every predicate column is the target's own.
    *table_placed* is the physical table the case binding places *entity* in.
    """
    in_z = next(
        axis["start_column"]
        for axis in entity.temporal_runtime_axes
        if axis["dimension"] == "transaction-time"
    )
    discriminator = tag(entity)
    predicate = [
        *_primary_key_columns(entity),
        *([discriminator[0]] if discriminator is not None else []),
        *(axis["end_column"] for axis in _as_of_axes(entity)),
        in_z,
    ]
    with contextlib.suppress(sqlglot.ParseError):
        tree = sqlglot.parse_one(statement, read=sqlglot_dialect(dialect))
        table, where = _dml_target_of(tree), tree.args.get("where")
        if not isinstance(tree, exp.Update) or table is None or not isinstance(where, exp.Where):
            return False
        conjuncts = tuple(_conjuncts(where.this))
        assignments = tree.expressions
        return (
            {arm for arm, value in tree.args.items() if value} == {"this", "expressions", "where"}
            and not tree.this.args.get("joins")
            and physical_table_of(table) == table_placed
            and len(assignments) == 1
            and isinstance(assignments[0], exp.EQ)
            and all(
                isinstance(side, exp.Column)
                and not side.table
                and isinstance(side.this, exp.Identifier)
                and physical_name(side.this) == in_z
                for side in (assignments[0].left, assignments[0].right)
            )
            and len(conjuncts) == len(predicate)
            and all(
                _gates_on(conjunct, column)
                for conjunct, column in zip(conjuncts, predicate, strict=True)
            )
        )
    return False


# --- cross-checking the neutral input against the golden binds -------------------


def assert_write_values(case: Case, expected: list[Any], actual: list[Any], statement: str) -> None:
    if len(expected) != len(actual):
        raise CaseFailure(
            f"{case.path.name}: the neutral write input supplies {len(expected)} write "
            f"value(s) but the golden binds carry {len(actual)} for {statement!r}."
        )
    for want, got in zip(expected, actual, strict=True):
        if not write_value_equal(want, got):
            raise CaseFailure(
                f"{case.path.name}: neutral write input value {want!r} != golden bind "
                f"{got!r} for {statement!r}."
            )


def _key_binds(predicate: Expr, column: str, keys: list[Any]) -> list[Any] | None:
    if len(keys) == 1:
        return keys if _gates_on(predicate, column) else None
    left = predicate.this
    if not isinstance(left, exp.Column) or physical_name(left.this) != column:
        return None
    if isinstance(predicate, exp.In) and len(predicate.expressions) == len(keys):
        return (
            keys
            if all(isinstance(item, exp.Placeholder) for item in predicate.expressions)
            else None
        )
    if isinstance(predicate, exp.EQ) and isinstance(predicate.right, exp.Any):
        array = predicate.right.this
        parameter = array.find(exp.Placeholder)
        if parameter is not None and transparent_placeholder(array, parameter):
            return [keys]
    return None


def assert_keyed_effect(
    case: Case,
    entity: Entity,
    statement: str,
    binds: list[Any],
    dialect: str,
    *,
    keys: list[Any],
    observed: Any,
    assignments: list[Any] | None,
) -> None:
    """Check one non-temporal effect after expanding grouped DML.

    An update binds its assignments before its ordered keys and guards.
    A deletion (``assignments=None``) binds only the predicate.
    """
    write = _existing_row_write(statement, dialect)
    table = case.entity_table(entity.canonical_name, dialect)
    if (
        write is None
        or write.deletes != (assignments is None)
        or physical_table_of(write.table) != table
    ):
        raise CaseFailure(
            f"{case.path.name}: {entity.name} write must target its own table {table} "
            f"with a keyed predicate, got {statement!r}."
        )
    expected = _key_binds(write.conjuncts[0], entity.identity_column, keys)
    guards = []
    if discriminator := tag(entity):
        guards.append(discriminator)
    version = version_column(entity)
    if version is not None and case.concurrency_mode == "optimistic":
        if observed is None:
            raise CaseFailure(f"{case.path.name}: an optimistic write requires a version.")
        guards.append((version, observed))
    prefix = assignments or []
    if (
        expected is None
        or _predicate_bind_offset(statement) != len(prefix)
        or len(write.conjuncts) != 1 + len(guards)
        or any(
            not _gates_on(operand, column)
            for operand, (column, _) in zip(write.conjuncts[1:], guards, strict=True)
        )
    ):
        raise CaseFailure(
            f"{case.path.name}: expected a predicate binding {entity.identity_column} "
            f"then {[column for column, _ in guards]}, got {statement!r}."
        )
    assert_write_values(case, prefix + expected + [value for _, value in guards], binds, statement)


# --- inheritance routing and the tag guard ---------------------------------------


def _primary_key_columns(entity: Entity) -> list[str]:
    """The physical primary-key column(s) of *entity* (its flattened definition)."""
    return [a["column"] for a in entity.attributes if a.get("primaryKey")]


def assert_inheritance_write_routing(
    case: Case,
    entity: Entity,
    step_statements: list[str],
    step_binds: list[list[Any]],
    dialect: str,
) -> None:
    """Assert an inheritance write's golden DML routes and guards correctly.

    A no-op on a non-inheritance entity. For a TABLE-PER-HIERARCHY concrete subtype
    every EXISTING-ROW statement in the step — a plain ``update`` / ``delete`` OR a
    milestone TEMPORAL close / inactivation (m-temporal-write) — MUST
    carry the tag GUARD among the identity predicates, canonically right after the
    primary key (m-inheritance, m-sql); a chained milestone INSERT derives the tag
    COLUMN instead, cross-checked where that statement's own column list is graded.
    For a TABLE-PER-CONCRETE-SUBTYPE concrete subtype
    every write (insert / close / delete) MUST target the subtype's OWN table (no
    shared table, no tag).

    Both facts are read off the golden's PARSE for the executing *dialect*, never off
    its text: the physical table and the guarded columns are rendered quoted where
    they are reserved or otherwise non-simple, and the quote character itself diverges
    per dialect (`m-dialect`).
    """
    discriminator = tag(entity)
    if discriminator is not None:  # table-per-hierarchy concrete subtype
        for statement, binds in zip(step_statements, step_binds, strict=True):
            if is_existing_row_statement(statement):
                _assert_existing_row_tag_guard(case, entity, statement, binds, dialect)
        return
    if entity.role == "concrete-subtype":  # table-per-concrete-subtype (tag is None)
        for statement in step_statements:
            _assert_concrete_table_routing(case, entity, statement, dialect)


def _assert_existing_row_tag_guard(
    case: Case, entity: Entity, statement: str, binds: list[Any], dialect: str
) -> None:
    """A table-per-hierarchy existing-row write carries the tag guard after the PK.

    The tag guard is the ``<tag.column> = ?`` equality joining the identity predicates
    immediately after the primary-key equality (m-inheritance / m-sql; resolved Q9),
    and its ``?`` binds the concrete subtype's ``tagValue`` — framework-derived, so it
    is pinned to the model, never authored. The optimistic version gate, when present,
    still binds LAST (after the tag).

    Both halves are read off the statement's own parse — the guard's shape from the
    predicate's first two conjuncts (:func:`_existing_row_write`), its bind position
    from the scanned placeholder count (:func:`_predicate_bind_offset`) — because a
    literal ``<pk> = ? and <tag> = ?`` fragment finds neither a quoted physical column
    nor a legally reformatted predicate, and a textual ``?`` count includes the ones
    inside string literals and quoted identifiers, which bind nothing.
    """
    tag_column, tag_value = tag(entity)  # type: ignore[misc]
    pk_columns = _primary_key_columns(entity)
    if len(pk_columns) != 1:  # the inheritance families key on a single-column pk (`id`)
        return
    write = _existing_row_write(statement, dialect)
    offset = _predicate_bind_offset(statement)
    guarded = (
        write is not None
        and len(write.conjuncts) > 1
        and _gates_on(write.conjuncts[0], pk_columns[0])
        and _gates_on(write.conjuncts[1], tag_column)
    )
    if not guarded or offset is None:
        raise CaseFailure(
            f"{case.path.name}: a table-per-hierarchy existing-row write of "
            f"{entity.name} MUST carry the tag guard immediately after the primary-key "
            f"equality (`{pk_columns[0]} = ? and {tag_column} = ?`), not found in golden "
            f"{statement!r}."
        )
    # The pk equality opens the predicate and binds one placeholder, so the tag's own
    # bind lands one past it — after the SET placeholders, before any opt-lock gate,
    # in either concurrency mode.
    tag_bind_index = offset + 1
    if tag_bind_index >= len(binds) or not write_value_equal(tag_value, binds[tag_bind_index]):
        actual = binds[tag_bind_index] if tag_bind_index < len(binds) else "<missing>"
        raise CaseFailure(
            f"{case.path.name}: the tag guard binds {actual!r} at position "
            f"{tag_bind_index}, but concrete subtype {entity.name}'s tagValue is "
            f"{tag_value!r} (the tag is framework-derived, never authored)."
        )


def _assert_concrete_table_routing(
    case: Case, entity: Entity, statement: str, dialect: str
) -> None:
    """A table-per-concrete-subtype write targets the subtype's OWN table.

    There is no shared table and no tag column (m-inheritance), so the concrete
    subtype is selected by WHICH table the DML targets: an insert / delete of that
    subtype MUST name its own table. The golden's target is compared to the model by
    the identifier it SPELLS (:func:`physical_table_of`), so a reserved
    physical table routes correctly under the quoting each dialect renders it with.
    """
    target = _dml_target(statement, dialect)
    if target is None:
        raise CaseFailure(
            f"{case.path.name}: could not read the DML target table from golden {statement!r}."
        )
    own = case.entity_table(entity.canonical_name, dialect)
    if physical_table_of(target) != own:
        raise CaseFailure(
            f"{case.path.name}: a table-per-concrete-subtype write of {entity.name} MUST "
            f"target its own table {str(own)!r} (no shared table), but the golden "
            f"targets {target.sql(dialect=sqlglot_dialect(dialect))}: {statement!r}."
        )
