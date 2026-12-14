"""Grade and execute a write sequence against its statement and table oracles."""

from __future__ import annotations

import datetime as dt
from collections.abc import Iterator, Mapping
from typing import Any, NamedTuple

import sqlglot
from sqlglot import exp

from ._case_execution import CaseExecution
from ._grouped_effects import GroupedEffectShapeError, ungrouped_effect
from ._sql_placeholders import placeholder_count
from .case import Case, Entity
from .case_assertions import CaseFailure, write_value_equal
from .database_binding import PhysicalTable
from .ddl_builder import qualified_table, quote_identifier
from .document_codec import encode_collection, encode_document, encode_leaf
from .keyed_write_validate import KeyedWriteApplicabilityError, validate_keyed_write
from .pk_gen import KEY_SEQUENCE, SEQUENCE_EXHAUSTION, NativeSequence, native_sequences
from .providers import DatabaseProvider
from .provisioning import apply_given, provision_empty
from .sql_canonical import sqlglot_dialect
from .sql_tables import physical_table_of
from .table_state import assert_table_state
from .temporality import temporal_axes
from .value_object_resolve import RejectionError
from .write_plan import (
    OPENING_MUTATIONS,
    assert_inheritance_write_routing,
    assert_keyed_effect,
    assert_write_values,
    classify_write_row,
    close_address_binds,
    golden_set_columns,
    has_temporal_gate,
    insert_value_rows,
    is_milestone_guard_statement,
    parse_insert_columns,
    tag,
    unit_resolving_reads,
    version_column,
    write_column_order,
)

__all__ = ["assert_write_sequence"]


def assert_write_sequence(case: Case, db: DatabaseProvider) -> None:
    """Grade the authored write sequence before setup, then execute it in order.

    The caller has selected a dialect with goldens and checked common case layers.
    """
    _assert_write_step_count(case, db.dialect)
    _assert_write_input_columns(case, db.dialect)
    provision_empty(case, db)
    apply_given(case, db)
    _execute_sequence(case, db)
    _assert_native_positions(case, db)


# --- primary-key generation (m-pk-gen native key sequence oracle) -----------


class _NativeAllocation(NamedTuple):
    """What a write sequence's native reservations reach, derived from the
    ``key-sequence`` declarations rather than from any allocator's answer.

    ``first_keys`` holds each reservation's first key by golden statement index,
    ``step_keys`` the keys each step's keyless rows take, in row order, and
    ``next_blocks`` the first key each reserved allocator's next reservation
    answers.
    """

    first_keys: Mapping[int, int]
    step_keys: Mapping[int, list[int]]
    next_blocks: Mapping[str, int]


def _key_sequence_key(entity: Entity) -> tuple[str, str] | None:
    """*entity*'s key attribute and allocator when a ``key-sequence`` declares it."""
    for attribute in entity.attributes:
        generation = attribute.get("pkGeneration")
        if attribute.get("primaryKey") and isinstance(generation, Mapping):
            if generation.get("strategy") == KEY_SEQUENCE:
                return attribute["name"], generation["name"]
    return None


def _keyless_rows(case: Case, step: Mapping[str, Any]) -> int:
    key = _key_sequence_key(case.model.entity(step["entity"]))
    if key is None or step["mutation"] not in OPENING_MUTATIONS:
        return 0
    return sum(1 for row in step.get("rows") or [] if key[0] not in row)


def _reservation_steps(case: Case) -> dict[int, int]:
    """Each reservation's golden statement index to the step whose writes follow
    it: a step's keys are allocated at its calls, before its flush writes any of
    them."""
    steps = case.write_sequence
    owners: dict[int, int] = {}
    step, written = 0, 0
    for index in range(len(case.golden_entries())):
        if index in case.reservations:
            if step >= len(steps):
                raise CaseFailure(
                    f"{case.path.name}: then.statements[{index}] reserves keys after the "
                    "sequence's last write, so no keyless row takes them"
                )
            if written:
                raise CaseFailure(
                    f"{case.path.name}: then.statements[{index}] reserves keys after "
                    f"writeSequence step {step} already wrote, so its rows were bound before "
                    "their keys were reserved"
                )
            owners[index] = step
            continue
        written += 1
        if step < len(steps) and written == steps[step].get("statements", 1):
            step, written = step + 1, 0
    return owners


def _native_allocation(case: Case, dialect: str) -> _NativeAllocation:
    """The native key sequence oracle (m-case-format *Reservation statements*).

    Each reservation of an allocator answers the block after the one its
    previous reservation answered, starting at ``initialValue`` and stepping by
    ``batchSize × incrementSize``; a block holds ``batchSize`` keys
    ``incrementSize`` apart, clipped to the key range. A step's keyless rows take
    keys only from the blocks its own reservations reserve, in order, and it
    reserves exactly as many as they need.
    """
    owners = _reservation_steps(case)
    sequences = native_sequences(case.model.entity_defs)
    reserved: dict[str, int] = {}
    first_keys: dict[int, int] = {}
    step_keys: dict[int, list[int]] = {}
    for position, step in enumerate(case.write_sequence):
        indices = sorted(index for index, owner in owners.items() if owner == position)
        keyless = _keyless_rows(case, step)
        if not indices and not keyless:
            continue
        key = _key_sequence_key(case.model.entity(step["entity"]))
        if key is None:
            raise CaseFailure(
                f"{case.path.name}: writeSequence step {position} reserves keys, but "
                f"{step['entity']}'s key is no key-sequence key"
            )
        sequence: NativeSequence = sequences[key[1]]
        blocks: list[list[int]] = []
        for index in indices:
            first = sequence.block_start(reserved.get(sequence.allocator, 0))
            reserved[sequence.allocator] = reserved.get(sequence.allocator, 0) + 1
            first_keys[index] = first
            blocks.append(sequence.block(first, dialect))
        keys = [allocated for block in blocks for allocated in block]
        if len(keys) < keyless or (blocks and len(keys) - len(blocks[-1]) >= keyless):
            raise CaseFailure(
                f"{case.path.name}: writeSequence step {position} authors {len(indices)} "
                f"reservation(s) for {keyless} keyless row(s) of {sequence.allocator!r}, whose "
                f"blocks hold {[len(block) for block in blocks]} key(s); a step reserves a "
                "block only when the one before it runs out"
            )
        step_keys[position] = keys[:keyless]
    next_blocks = {
        allocator: sequences[allocator].block_start(count) for allocator, count in reserved.items()
    }
    return _NativeAllocation(first_keys, step_keys, next_blocks)


def _with_allocated_keys(
    entity: Entity, rows: list[dict[str, Any]], keys: list[int]
) -> list[dict[str, Any]]:
    """*rows* with each keyless row stating, in order, the key the oracle derives
    for it, so the golden binds are cross-checked against those keys."""
    if not keys:
        return rows
    key = _key_sequence_key(entity)
    assert key is not None  # only a key-sequence step derives keys
    pending = iter(keys)
    return [row if key[0] in row else {key[0]: next(pending), **row} for row in rows]


def _assert_reservation(
    case: Case,
    execution: CaseExecution,
    index: int,
    statement: str,
    binds: list[Any],
    first_key: int,
) -> None:
    """Run golden reservation *index* and require the one row it answers to
    start with the block's first key the declarations derive."""
    rows = execution.query(statement, binds)
    answered = [next(iter(row.values())) for row in rows]
    if answered != [first_key]:
        raise CaseFailure(
            f"{case.path.name}: the reservation then.statements[{index}] answered first "
            f"key(s) {answered}, not the declaration-derived {[first_key]}"
        )


def _assert_native_positions(case: Case, db: DatabaseProvider) -> None:
    """Every allocator the sequence reserved from now answers the block after its
    last reservation's: its native position is the declarations' too. Where that
    block lies past the key range the sequence is exhausted, and its next
    reservation fails with the dialect's own exhaustion code rather than wrapping."""
    next_blocks = _native_allocation(case, db.dialect).next_blocks
    sequences = native_sequences(case.model.entity_defs)
    placement = case.setup_placement(db.dialect)
    execution = CaseExecution(case, db)
    for allocator, expected in next_blocks.items():
        sequence = qualified_table(placement.sequences[allocator], db.dialect)
        exhausted = expected > sequences[allocator].key_range(db.dialect)[1]
        try:
            observed = (
                execution.query("select nextval(cast(? as regclass))", [sequence])
                if db.dialect == "postgres"
                else execution.query(f"select nextval({sequence})")
            )
        except Exception as exc:
            code = db.native_error_code(exc)
            if exhausted and str(code) == SEQUENCE_EXHAUSTION[db.dialect]:
                continue
            raise CaseFailure(
                f"{case.path.name}: sequence {sequence}'s next reservation failed with "
                f"native code {code!r}, not "
                + (
                    f"the {db.dialect} exhaustion code {SEQUENCE_EXHAUSTION[db.dialect]!r}"
                    if exhausted
                    else f"the declaration-derived block {expected}"
                )
            ) from exc
        answered = [next(iter(row.values())) for row in observed]
        if exhausted:
            raise CaseFailure(
                f"{case.path.name}: sequence {sequence} next answers {answered}, but the "
                f"declarations leave it exhausted past {expected - 1}"
            )
        if answered != [expected]:
            raise CaseFailure(
                f"{case.path.name}: sequence {sequence} next answers {answered}, not the "
                f"declaration-derived {[expected]} after the case's reservations"
            )


class _DocumentAssignment(NamedTuple):
    """One independently derived assigned Document Path and the complete encoded
    value that lands there.

    The two positions a Parallax assignment reaches — a leaf and a whole
    occurrence — differ only in how that value is spelled, a leaf encoding against
    a whole occurrence document, so nothing downstream branches on which one it
    was: an assigned occurrence binds its subtree whole, exactly as a leaf binds
    its own value.
    """

    path: tuple[str, ...]
    value: Any


# --- write sequences (m-temporal-write) ---------------------------------------------------


def _assert_write_step_count(case: Case, dialect: str) -> None:
    """The DML statement count MUST equal the sum of the steps' declared counts,
    and the Database Calls MUST be that plus every reservation and resolving read
    the sequence owes.

    Each ``writeSequence`` step declares how many golden DML statements it emits
    (default 1); the total over the sequence is the DML statement count, which
    MUST equal the number of then.statements for the dialect that are not
    reservations. ``databaseCalls`` counts every call that reached the database,
    so it is that total plus every reservation plus one
    resolving read per entry writing against existing state
    (:func:`write_plan.unit_resolving_reads`) — the read a keyed write verb's source
    requires, which is work the framework genuinely does. A Locking
    target Bitemporal entry's acquisition holds the rectangle the
    case's own history leaves current at its ``validFrom``
    (:func:`_acquired_start`), which decides whether its flush reads any
    coverage beyond it.
    """
    statements = case.golden_statements(dialect)
    reservations = len(case.reservations)
    written = len(statements) - reservations
    step_total = sum(step.get("statements", 1) for step in case.write_sequence)
    if written != step_total:
        raise CaseFailure(
            f"{case.path.name}: then.statements ({dialect}) has {written} DML "
            f"statement(s) but the writeSequence declares {step_total} "
            f"(sum of per-step statement counts). They MUST be equal."
        )
    reads = sum(
        unit_resolving_reads(
            case, [entry], acquired_start=lambda entry: _acquired_start(case, entry)
        )
        for entry in case.write_sequence
    )
    if len(statements) + reads != case.database_calls:
        raise CaseFailure(
            f"{case.path.name}: then.statements ({dialect}) has {written} DML "
            f"statement(s) and {reservations} reservation(s), and the sequence owes {reads} "
            f"resolving read(s), but databaseCalls is {case.database_calls}."
        )


# The full-bitemporal `*Until` rectangle-split mutations: a Valid-Time-bounded
# write whose ① carries the valid-time window (`at`/`until`/`validFrom`).
_UNTIL_MUTATIONS = ("insertUntil", "amendUntil", "terminateUntil")

# The plain (UNBOUNDED) bitemporal rectangle-split mutations: an everyday retroactive
# correction/termination from an instant onward with no upper Valid-Time bound
# (`m-temporal-write-022` / `m-temporal-write-023`). Like the `*Until` trio they close
# the original on the Transaction-Time dimension and chain head / (new-)tail milestones, but
# the residual window runs to the open bound (thru_z), so ① carries no `until`.
_PLAIN_SPLIT_MUTATIONS = ("amend", "terminate")

# The rectangle-split mutations that END coverage rather than carrying a changed
# value forward: they re-open the head (and, when windowed, the tail) but no slice
# for the window itself.
_TERMINATE_MUTATIONS = ("terminate", "terminateUntil")


# `m-dialect` *Unchanged-row count*.
_COUNTS_UNCHANGED_ROWS = frozenset({"postgres", "mariadb"})


def _is_bitemporal(entity: Entity) -> bool:
    """Whether an entity carries BOTH as-of axes (Valid Time + Transaction Time) — the
    full-bitemporal rectangle profile, where a plain `amend` / `terminate` is a
    milestone rectangle split (close + chain), not the audit-only close-and-open."""
    axes = {dim.get("dimension") for dim in entity.temporal_runtime_axes}
    return {"valid-time", "transaction-time"} <= axes


def _is_milestone_guard(entity: Entity, step: Mapping[str, Any]) -> bool:
    return (
        entity.is_temporal
        and not _is_bitemporal(entity)
        and step["mutation"] == "amend"
        and step.get("statements", 1) == 1
    )


def _document_path_bind(path: tuple[str, ...]) -> str:
    """The bind addressing *path* inside a MariaDB `json_set`: the same ``$.a.b``
    JSON-path string its `json_value` extraction takes (m-dialect). Spelled here
    rather than taken from any implementation: the ①↔② cross-check is an
    independent derivation, so it must know the spelling itself.
    """
    return "$." + ".".join(path)


def _document_assignments(
    case: Case, entity: Entity, row: dict[str, Any]
) -> tuple[_DocumentAssignment, ...]:
    """The ordered Document Paths one revising ① row assigns, canonical order.

    A revising statement writes only the paths it names (`m-storage-layout`), so
    this is the resident member sequence narrowed to the row's own keys — never the
    whole document. An assigned occurrence contributes ONE path carrying its whole
    encoded document, because assigning one replaces its subtree rather than
    reaching inside it. Order is the layout's, not the row's, because both
    dialects' mutation expressions carry assignments in canonical order
    (`m-dialect`).
    """
    resident = case.model.storage_layout.document(entity.canonical_name).members
    assignments: list[_DocumentAssignment] = []
    for member in resident:
        name = member.name
        if name not in row:
            continue
        value = row[name]
        if member.type_spelling is None:
            occurrence = entity.value_object_by_name(name)
            assignments.append(_DocumentAssignment(member.path, encode_document(occurrence, value)))
        elif member.many:
            assignments.append(
                _DocumentAssignment(member.path, encode_collection(member.type_spelling, value))
            )
        else:
            assignments.append(
                _DocumentAssignment(member.path, encode_leaf(member.type_spelling, value))
            )
    return tuple(assignments)


def _document_assignment_binds(
    assignments: tuple[_DocumentAssignment, ...], dialect: str
) -> list[Any]:
    """The canonical logical binds a document mutation carries before provider
    adaptation: on Postgres one object keyed by each assigned top-level member,
    on MariaDB one path and value pair per assignment (m-dialect)."""
    if dialect != "mariadb":
        return [{assignment.path[0]: assignment.value for assignment in assignments}]
    binds: list[Any] = []
    for assignment in assignments:
        binds.extend([_document_path_bind(assignment.path), assignment.value])
    return binds


def _assert_carried_document(
    case: Case, derived: Any, golden: Any, statement: str, path: str = ""
) -> None:
    """Grade one chained milestone's Structured Column against the members ① names.

    A temporal successor's document is its predecessor's, patched. ① states one
    logical row and can therefore fix only what the model declares; every other key
    the golden carries came from the row the successor supersedes, which is the
    whole claim of retaining that document rather than rebuilding it. So every
    position ① resolves — each top-level member and, inside an occurrence, each of
    ITS declared members — MUST appear with the value the codec spells for it, while
    a key ① names nowhere is admitted rather than refused.
    """
    if not isinstance(golden, dict) or not isinstance(derived, dict):
        raise CaseFailure(
            f"{case.path.name}: the golden chained-milestone Structured Column bind {golden!r} "
            f"is not a document at {path or 'the document root'!r} for {statement!r}."
        )
    for key, want in derived.items():
        location = f"{path}.{key}" if path else key
        if key not in golden:
            raise CaseFailure(
                f"{case.path.name}: the neutral write input names {location!r} inside the "
                f"Structured Column, and the golden chained-milestone document omits it for "
                f"{statement!r}."
            )
        _assert_carried_value(case, want, golden[key], statement, location)


def _assert_carried_value(case: Case, derived: Any, golden: Any, statement: str, path: str) -> None:
    """Grade one position of a carried document: a subtree, an array, or a leaf.

    An array is the stored form of a `many` occurrence, which is ordered and
    compares element by element at equal length (`m-document-codec`), so position
    pairs the two sides and each element is graded on the same terms the enclosing
    document is — an element that is itself a document admits a key ① names
    nowhere, exactly as the document around it does.
    """
    if isinstance(derived, dict) and isinstance(golden, dict):
        _assert_carried_document(case, derived, golden, statement, path)
        return
    if isinstance(derived, list) and isinstance(golden, list):
        if len(derived) != len(golden):
            raise CaseFailure(
                f"{case.path.name}: the neutral write input's {path!r} array carries "
                f"{len(derived)} element(s) and the golden chained-milestone document carries "
                f"{len(golden)} for {statement!r}."
            )
        for index, (element, golden_element) in enumerate(zip(derived, golden, strict=True)):
            _assert_carried_value(case, element, golden_element, statement, f"{path}[{index}]")
        return
    if not write_value_equal(derived, golden):
        raise CaseFailure(
            f"{case.path.name}: neutral write input value {derived!r} != golden document key "
            f"{path!r} value {golden!r} for {statement!r}."
        )


def _assert_write_input_columns(case: Case, dialect: str) -> None:
    """Cross-check each non-temporal write step's neutral input (①) against golden (②).

    The corpus is self-validating regardless of any adapter: a GENERATING adapter
    derives the emitted column list from ① (``rows``) classified against the model,
    so the harness asserts that same classification agrees with the authored golden.
    Per non-temporal write step the columns ① resolves to — in Table Layout
    order, filtered to the present attributes — MUST equal the golden's INSERT / SET
    column list, and ①'s values, keys and required guards MUST account for the
    golden binds. Comparing against the golden is legitimate: the harness compares two
    AUTHORED representations, never grading its own generation.

    A TEMPORAL step is Family B: it ALWAYS writes the entity's full physical row, so
    the column list stays layout-sourced (``write_column_order``) and ① carries only the
    domain values (``rows``) plus the handle-supplied transaction instant ``at``
    (→ ``in_z``), with the ``start_column = instant`` / ``end_column = infinity``
    bookkeeping DERIVED, never authored (:func:`_assert_temporal_input`). A
    full-bitemporal ``*Until`` step is the rectangle-split analogue: its ① carries the
    valid-time window (``at`` / ``until`` / ``validFrom``), cross-checked by
    :func:`_assert_until_input`. A keyless row of a key-sequence step is cross-checked
    as stating the key the native allocation oracle derives for it
    (:func:`_native_allocation`).

    ① is REQUIRED on every writeSequence step (the permanent Family A + Family B
    contract, enforced in the schema): a keyed step authors ``rows`` and a target
    step its one ``row``, which :attr:`~reference_harness.case.Case.write_sequence`
    states as the keyed update's ``rows``, so there is no presence-tolerance here.
    Family C — scenario write steps and boundary cases — carries no writeSequence,
    so it is exempt by construction.
    """
    statements = case.golden_statements(dialect)
    written = [index for index in range(len(statements)) if index not in case.reservations]
    allocated = _native_allocation(case, dialect).step_keys
    stmt_index = 0
    for position, (step, authored) in enumerate(
        zip(case.write_sequence, case.when.get("writeSequence", []), strict=True)
    ):
        count = step.get("statements", 1)
        entity = case.model.entity(step["entity"])
        rows = _with_allocated_keys(
            entity, _step_input_rows(case, step, entity), allocated.get(position, [])
        )
        mutation = step["mutation"]
        # Whether ① describes a row being OPENED whole or a sparse revision. The
        # mutation decides it for a non-temporal step; a TEMPORAL step's every
        # chained milestone writes the entity's full physical row whatever verb
        # opened it (`m-temporal-write`), so its ① is an opening
        # row even under `update` / `terminate`.
        classified = [
            classify_write_row(
                case,
                entity,
                row,
                mutation=mutation,
                opening=mutation in OPENING_MUTATIONS or entity.is_temporal,
            )
            for row in rows
        ]
        # A writeSequence step carries write instructions' own members
        # (`mutation` / `entity` / `rows`, or a target step's `row`), so its
        # authored form is judged through the SAME validator the buffered
        # scenario write reaches.
        try:
            validate_keyed_write(entity, authored)
        except (RejectionError, KeyedWriteApplicabilityError) as exc:
            raise CaseFailure(
                f"{case.path.name}: writeSequence step on {step['entity']}: {exc}"
            ) from exc
        indices = written[stmt_index : stmt_index + count]
        step_statements, step_binds = _ungrouped_effects(
            case,
            [statements[index] for index in indices],
            [case.statement_binds(index, dialect) for index in indices],
        )
        # A full-bitemporal step is a RECTANGLE SPLIT: the windowed `*Until` trio, or
        # a plain (unbounded) `update` / `terminate` on a two-axis entity (the everyday
        # retroactive correction / termination, `m-temporal-write-022` / `-023`). Both close
        # the original on the Transaction-Time dimension and chain head / (new-)tail milestones, so
        # both route through the rectangle-split cross-check — never the audit-only
        # close-and-open, which would mis-count the chained inserts.
        if mutation in _UNTIL_MUTATIONS or (
            _is_bitemporal(entity) and mutation in _PLAIN_SPLIT_MUTATIONS
        ):
            _assert_until_input(
                case, entity, classified, step, step_statements, step_binds, dialect
            )
        elif _is_milestone_guard(entity, step):
            _assert_milestone_guard(
                case, entity, step, classified[0][1], step_statements[0], step_binds[0], dialect
            )
        elif entity.is_temporal:
            _assert_temporal_input(
                case, entity, classified, step, step_statements, step_binds, dialect
            )
        elif mutation == "insert":
            _assert_insert_input(case, entity, classified, step_statements, step_binds, dialect)
        else:
            _assert_keyed_input(
                case,
                entity,
                classified,
                step_statements,
                step_binds,
                dialect=dialect,
                rows=rows,
                delete=mutation == "delete",
            )
        if entity.is_temporal or mutation == "insert":
            assert_inheritance_write_routing(case, entity, step_statements, step_binds, dialect)
        stmt_index += count


def _step_input_rows(case: Case, step: Mapping[str, Any], entity: Entity) -> list[dict[str, Any]]:
    """A writeSequence step's ① ``rows``, which every step carries.

    A temporal step's milestone-chain cross-checks read one row, so this harness
    grades a temporal step only when it carries exactly one.
    """
    rows = step.get("rows")
    if rows is None:
        raise CaseFailure(
            f"{case.path.name}: writeSequence step on {step['entity']} carries no "
            f"neutral write input (① `rows`) — required on every writeSequence step."
        )
    if entity.is_temporal and len(rows) != 1:
        raise CaseFailure(
            f"{case.path.name}: writeSequence step on {step['entity']} carries "
            f"{len(rows)} rows; this harness cross-checks a temporal step's milestone "
            f"chain from one row, so author a temporal step per row."
        )
    return rows


def _ungrouped_effects(
    case: Case, statements: list[str], binds: list[list[Any]]
) -> tuple[list[str], list[list[Any]]]:
    """*statements* with each PostgreSQL grouped effect spelled as the keyed
    updates it applies, one per source row (:func:`ungrouped_effect`), so a step's
    per-row cross-check grades every row it writes whichever form executes them."""
    expanded: list[str] = []
    expanded_binds: list[list[Any]] = []
    for statement, statement_binds in zip(statements, binds, strict=True):
        try:
            rows = ungrouped_effect(statement, statement_binds)
        except GroupedEffectShapeError as exc:
            raise CaseFailure(
                f"{case.path.name}: the grouped-effect golden {statement!r} {exc}."
            ) from exc
        if rows is None:
            expanded.append(statement)
            expanded_binds.append(statement_binds)
            continue
        for lone, lone_binds in rows:
            expanded.append(lone)
            expanded_binds.append(lone_binds)
    return expanded, expanded_binds


def _assert_insert_input(
    case: Case,
    entity: Entity,
    classified: list[tuple[dict[str, Any], Any, dict[str, Any], Any]],
    step_statements: list[str],
    step_binds: list[list[Any]],
    dialect: str,
) -> None:
    if not step_statements:
        return
    version_col = version_column(entity)
    # A step whose rows each insert alone emits one single-row INSERT per row
    # (statements == rows); a set-based batched insert (m-unit-work-101) is one multi-row INSERT.
    per_row = len(step_statements) == len(classified) and len(step_statements) > 1
    if per_row:
        for cls, statement, binds in zip(classified, step_statements, step_binds, strict=True):
            _assert_insert_statement(case, entity, [cls], version_col, statement, binds, dialect)
        return
    _assert_insert_statement(
        case,
        entity,
        classified,
        version_col,
        step_statements[0],
        step_binds[0] if step_binds else [],
        dialect,
    )


def _assert_insert_statement(
    case: Case,
    entity: Entity,
    classified: list[tuple[dict[str, Any], Any, dict[str, Any], Any]],
    version_col: str | None,
    statement: str,
    binds: list[Any],
    dialect: str,
) -> None:
    golden_columns = parse_insert_columns(case, statement)
    order = write_column_order(case, entity)
    domain = [c for c in order if any(c in cols for cols, *_ in classified)]
    # A TABLE-PER-HIERARCHY insert writes the tag column from the concrete subtype's
    # tagValue (m-inheritance) — a FRAMEWORK-DERIVED column, never carried in ① —
    # slotted at its Discriminator-tier position, exactly as the version column is derived.
    discriminator = tag(entity)
    if discriminator is not None and discriminator[0] in domain:
        raise CaseFailure(
            f"{case.path.name}: the neutral write input (①) carries the tag "
            f"column {discriminator[0]!r}, which a table-per-hierarchy write derives from "
            f"the concrete subtype's tagValue (m-inheritance), never authored."
        )
    emitted = [
        c for c in order if c in domain or (discriminator is not None and c == discriminator[0])
    ]
    # A VERSIONED insert appends the framework-owned version column with the DERIVED
    # initial value `1` (never authored in ①, so it is not in the row's columns).
    present = [*emitted, version_col] if version_col is not None else emitted
    if golden_columns != [quote_identifier(c, dialect) for c in present]:
        raise CaseFailure(
            f"{case.path.name}: the golden INSERT column list {golden_columns} != the "
            f"columns the neutral write input resolves to {present} (Table Layout order, "
            f"present attributes"
            f"{' + derived tag' if discriminator is not None else ''}"
            f"{' + derived version' if version_col is not None else ''})."
        )
    expected: list[Any] = []
    for cols, *_ in classified:
        for column in emitted:
            if discriminator is not None and column == discriminator[0]:
                # The tag's bind is the concrete subtype's tagValue, DERIVED
                # from the model (m-inheritance), never an ① literal.
                expected.append(discriminator[1])
            else:
                expected.append(cols[column])
        if version_col is not None:
            expected.append(1)  # derived initial version (m-concurrency baseline), never authored
    row_major = [cell for row in insert_value_rows(case, statement, binds) for cell in row]
    assert_write_values(case, expected, row_major, statement)


def _assert_keyed_input(
    case: Case,
    entity: Entity,
    classified: list[tuple[dict[str, Any], Any, dict[str, Any], Any]],
    step_statements: list[str],
    step_binds: list[list[Any]],
    *,
    dialect: str,
    rows: list[dict[str, Any]],
    delete: bool,
) -> None:
    version = version_column(entity)
    assignments = [] if delete else [_document_assignments(case, entity, row) for row in rows]
    collapsed = len(step_statements) == 1 and len(classified) > 1 and version is None
    if collapsed:
        if not delete:
            _assert_uniform_assignments(case, entity, classified, assignments)
    elif len(step_statements) != len(classified):
        raise CaseFailure(
            f"{case.path.name}: expected one effect per key, found {len(step_statements)} "
            f"effects for {len(classified)} keys."
        )
    for index, (statement, binds) in enumerate(zip(step_statements, step_binds, strict=True)):
        _, pk, set_cols, observed = classified[index]
        keys = [key for _, key, _, _ in classified] if collapsed else [pk]
        values = (
            None
            if delete
            else _update_values(
                case, entity, statement, dialect, set_cols, assignments[index], version, observed
            )
        )
        assert_keyed_effect(
            case,
            entity,
            statement,
            binds,
            dialect,
            keys=keys,
            observed=observed,
            assignments=values,
        )


def _update_values(
    case: Case,
    entity: Entity,
    statement: str,
    dialect: str,
    set_cols: dict[str, Any],
    patches: tuple[_DocumentAssignment, ...],
    version: str | None,
    observed: Any,
) -> list[Any]:
    document_column = case.model.storage_layout.document(entity.canonical_name).column
    columns: list[str] = []
    values: list[Any] = []
    for column in write_column_order(case, entity):
        if column == document_column and patches:
            columns.append(column)
            values.extend(_document_assignment_binds(patches, dialect))
        elif column in set_cols:
            columns.append(column)
            values.append(set_cols[column])
    if version is not None:
        if observed is None:
            raise CaseFailure(
                f"{case.path.name}: a versioned update's neutral write input MUST "
                f"carry observedVersion — the version advance is derived from it."
            )
        columns.append(version)
        values.append(observed + 1)
    golden = golden_set_columns(case, statement)
    if golden != [quote_identifier(c, dialect) for c in columns]:
        raise CaseFailure(
            f"{case.path.name}: the golden SET column list {golden} != the columns "
            f"the neutral write input resolves to {columns}."
        )
    return values


def _assert_uniform_assignments(
    case: Case,
    entity: Entity,
    classified: list[tuple[dict[str, Any], Any, dict[str, Any], Any]],
    assignments: list[tuple[_DocumentAssignment, ...]],
) -> None:
    """Every row of a COLLAPSED update assigns the identical non-key values.

    One statement addressing several keys carries ONE assignment shape, so
    `m-unit-work` collapses a run only when the values are uniform across the
    keys and keeps incompatible writes in separate steps. That is what licenses
    the first row to stand for the step: without it, a later row's changed value
    would ride a golden derived from the first and the case would pass on a
    statement that never writes it.
    """
    for position, (_columns, pk, set_cols, _observed) in enumerate(classified[1:], start=1):
        patches = assignments[position]
        if set_cols == classified[0][2] and patches == assignments[0]:
            continue
        raise CaseFailure(
            f"{case.path.name}: a collapsed {entity.name} UPDATE is ONE statement over several "
            f"keys, so every ① row assigns the identical non-key values (m-unit-work) — row "
            f"{position} (pk {pk!r}) assigns {sorted(set_cols.items())!r} against row 0's "
            f"{sorted(classified[0][2].items())!r}; incompatible values stay separate steps."
        )


def _assert_temporal_input(
    case: Case,
    entity: Entity,
    classified: list[tuple[dict[str, Any], Any, dict[str, Any], Any]],
    step: dict[str, Any],
    step_statements: list[str],
    step_binds: list[list[Any]],
    dialect: str,
) -> None:
    """Cross-check a Transaction-Time-Only write step's ① against its golden DML.

    A milestone-chaining write ALWAYS writes the entity's full physical row (DQ-B
    Family B), so the emitted column list is layout-sourced (``write_column_order``) —
    ① carries only the domain values (``rows``) plus the handle-supplied
    Transaction-Time instant ``at`` (→ ``in_z``). The bookkeeping
    ``start_column = instant`` and the open bound
    ``end_column = infinity`` are DERIVED, never authored in ① (the m-temporal-read milestone
    discipline stays under test). The gate cross-checks, per statement: an ``insert``
    (open a milestone) writes the full physical row with ``start_column = instant`` and
    ``end_column = infinity``; a close (``update`` step 1 / ``terminate``) binds
    ``[instant, pk, infinity]`` — sets ``end_column = instant`` addressed on the one
    Transaction-Time-current milestone, which on a single axis is the pk plus
    ``end_column = infinity`` alone (:func:`write_plan.close_address_binds`); an ``update``
    chains a second full-row insert carrying the row's columns.

    A BITEMPORAL step never reaches this cross-check's close: a two-axis
    ``update`` / ``terminate`` is a rectangle split routed to
    :func:`_assert_until_input`, and only its opening ``insert`` lands here.
    """
    transaction_time = next(
        (a for a in entity.temporal_runtime_axes if a["dimension"] == "transaction-time"), None
    )
    if transaction_time is None:
        raise CaseFailure(
            f"{case.path.name}: active temporal writes require a Transaction-Time dimension."
        )
    valid_time = next(
        (a for a in entity.temporal_runtime_axes if a["dimension"] == "valid-time"), None
    )
    axis, at, instant_key = transaction_time, step.get("at"), "at"
    in_z, infinity = axis["start_column"], axis.get("infinity", "infinity")
    full_columns = list(write_column_order(case, entity))
    if at is None:
        raise CaseFailure(
            f"{case.path.name}: a temporal write step's neutral write input (①) MUST carry "
            f"`{instant_key}` (the milestone instant → {in_z}), which is DERIVED into the "
            f"milestone bookkeeping, never read from the golden."
        )
    valid_from = step.get("validFrom")
    if valid_time is not None and valid_from is None:
        raise CaseFailure(
            f"{case.path.name}: a Valid-Time write step's neutral write input (①) MUST "
            "carry `validFrom`, which is DERIVED into the start column."
        )
    # The step's only row: a temporal step carrying any other count is refused
    # before this cross-check runs.
    (columns, pk, _set_cols, _observed) = classified[0]
    # A TABLE-PER-HIERARCHY concrete subtype's milestone rows carry the framework-owned
    # tag column, DERIVED from its `tagValue` (m-inheritance) — the chained INSERT sets
    # it at its Discriminator-tier slot and the close GUARDS on it right after the pk, exactly
    # as the non-temporal concrete-subtype write does. Absent for a table-per-concrete-
    # subtype / non-inheritance entity (an ordinary single-table milestone write).
    discriminator = tag(entity)
    # The full physical row an opening INSERT writes: an axis start takes its
    # instant, an axis end the open bound, and the tag column its tag value, in
    # that precedence; every other column carries ①'s value.
    derived: dict[str, Any] = {
        **({discriminator[0]: discriminator[1]} if discriminator is not None else {}),
        **dict.fromkeys(
            (temporal_axis["end_column"] for temporal_axis in entity.temporal_runtime_axes),
            infinity,
        ),
        transaction_time["start_column"]: at,
        **({valid_time["start_column"]: valid_from} if valid_time is not None else {}),
    }
    opened_row = [
        derived[column] if column in derived else columns.get(column) for column in full_columns
    ]

    def assert_close(statement: str, binds: list[Any]) -> None:
        # A close sets `out_z = at` on the milestone its address selects — no domain
        # values, just the derived bounds. A Transaction-Time-Only entity has one axis,
        # so the address supplies no observed Valid-Time end. Whether the close also
        # GATES is decided by the SQL shape, exactly as the bitemporal split's own
        # close is: a gated one appends the observed milestone's `in_z` LAST, and the
        # gate's bind is reconstructed from the case's own history rather than
        # authored on the step (:func:`_observed_milestone_start`) — or, on a
        # target step, is the start its caller states (:func:`_gate_start`).
        expected = [at, *close_address_binds(case, entity, pk, None)]
        gated = has_temporal_gate(statement, transaction_time["start_column"], dialect)
        if gated or step.get("target"):
            start = _gate_start(
                case, step, _observed_milestone_start(case, entity, step, pk, dialect)
            )
            if gated:
                expected.append(start)
        assert_write_values(case, expected, binds, statement)

    mutation = step["mutation"]
    if mutation == "insert":
        _assert_milestone_open(
            case, entity, full_columns, opened_row, step_statements[0], step_binds[0], dialect
        )
    elif mutation == "amend":
        assert_close(step_statements[0], step_binds[0])
        _assert_milestone_open(
            case, entity, full_columns, opened_row, step_statements[1], step_binds[1], dialect
        )
    elif mutation == "terminate":
        assert_close(step_statements[0], step_binds[0])
    else:
        raise CaseFailure(
            f"{case.path.name}: unexpected temporal mutation {mutation!r} for a ① cross-check."
        )


def _assert_milestone_guard(
    case: Case,
    entity: Entity,
    step: dict[str, Any],
    pk: Any,
    statement: str,
    binds: list[Any],
    dialect: str,
) -> None:
    """Grade a milestone guard's golden against its step (`m-case-format`); what
    it matches is graded where it executes (:func:`_execute_sequence`)."""
    if dialect not in _COUNTS_UNCHANGED_ROWS:
        raise CaseFailure(
            f"{case.path.name}: a guard golden is stated for {dialect}, whose write count "
            f"does not report an unchanged row (`m-dialect` 'Unchanged-row count'), so no "
            f"guard can prove the milestone there."
        )
    transaction_time = next(
        a for a in entity.temporal_runtime_axes if a["dimension"] == "transaction-time"
    )
    in_z = transaction_time["start_column"]
    if not is_milestone_guard_statement(
        statement, entity, case.entity_table(entity.canonical_name, dialect), dialect
    ):
        raise CaseFailure(
            f"{case.path.name}: a one-statement Transaction-Time-Only update is the guard that "
            f"keeps its milestone — `set {in_z} = {in_z}` on the milestone's address, gated on "
            f"its observed {in_z} — not {statement!r}."
        )
    expected = [
        *close_address_binds(case, entity, pk, None),
        _observed_milestone_start(case, entity, step, pk, dialect),
    ]
    assert_write_values(case, expected, binds, statement)
    current = _current_milestone_row(case, entity, step, pk)
    key_member = next(
        attribute["name"] for attribute in entity.attributes if attribute.get("primaryKey")
    )
    for member, value in step["rows"][0].items():
        if member != key_member and not write_value_equal(value, current.get(member)):
            raise CaseFailure(
                f"{case.path.name}: a guard keeps the milestone of {entity.name} pk {pk!r}, so "
                f"every value its step assigns is the one that milestone holds — {member} "
                f"assigns {value!r}, and the milestone holds {current.get(member)!r}."
            )


def _current_milestone_row(
    case: Case, entity: Entity, step: dict[str, Any], pk: Any
) -> dict[str, Any]:
    """The member values of the one milestone of *pk* the case's own history
    leaves current before *step*."""
    tx_axis = next(
        axis for axis in temporal_axes(entity.runtime_facts) if axis.dimension == "transaction-time"
    )
    key_member = next(
        attribute["name"] for attribute in entity.attributes if attribute.get("primaryKey")
    )
    current: dict[str, Any] = {}
    if case.load_fixtures:
        open_rows = [
            row
            for row in entity.rows
            if write_value_equal(row.get(key_member), pk)
            and write_value_equal(row.get(tx_axis.end.name), "infinity")
        ]
        if len(open_rows) == 1:
            current = dict(open_rows[0])
    for prior in _prior_steps_for_key(case, entity, step, pk):
        if prior["mutation"] in _TERMINATE_MUTATIONS:
            current = {}
        else:
            current = {**current, **prior["rows"][0]}
    return current


def _assert_milestone_open(
    case: Case,
    entity: Entity,
    full_columns: list[str],
    expected: list[Any],
    statement: str,
    binds: list[Any],
    dialect: str,
) -> None:
    """Grade a milestone-opening INSERT against the full physical row it writes."""
    golden_columns = parse_insert_columns(case, statement)
    if golden_columns != [quote_identifier(c, dialect) for c in full_columns]:
        raise CaseFailure(
            f"{case.path.name}: the golden temporal INSERT column list {golden_columns} != "
            f"the entity's full physical row {full_columns} — a milestone always writes the "
            f"whole row (metamodel-sourced, not derived from ①)."
        )
    document_column = case.model.storage_layout.document(entity.canonical_name).column
    if not document_column or len(binds) != len(expected):
        assert_write_values(case, expected, binds, statement)
        return
    # Under Relational Document Layout a chained milestone's Structured Column
    # is the predecessor's own document with the mutation's changes patched
    # into it, so ① fixes the members it names and NOT the whole document: a
    # key no member declares rides forward from the row the successor
    # supersedes, and `then.tableState` is what grades that it did.
    position = full_columns.index(document_column)
    _assert_carried_document(case, expected[position], binds[position], statement)
    assert_write_values(
        case,
        [*expected[:position], *expected[position + 1 :]],
        [*binds[:position], *binds[position + 1 :]],
        statement,
    )


def _assert_until_input(
    case: Case,
    entity: Entity,
    classified: list[tuple[dict[str, Any], Any, dict[str, Any], Any]],
    step: dict[str, Any],
    step_statements: list[str],
    step_binds: list[list[Any]],
    dialect: str,
) -> None:
    """Cross-check a full-bitemporal RECTANGLE-SPLIT step's ① against its golden (②).

    A rectangle-split write inactivates the observed rectangle on the TRANSACTION-TIME
    axis at the transaction instant and chains head / (middle) / (new-)tail rows at
    fresh Transaction Time ``[at, infinity)``, partitioned on the VALID-TIME axis around
    the mutation instant. Three forms share this cross-check:

      * a WINDOWED ``*Until`` write bounds the change to ``[validFrom, until)``
        (`m-temporal-write-017` / `-018` / `-024`); ① carries both ``at`` and ``until``;
      * a PLAIN (unbounded) ``update`` / ``terminate`` corrects/ends the value from
        ``validFrom`` ONWARD (`m-temporal-write-022` / `-023`); ① carries ``at`` but
        no ``until`` — the residual window runs to the open bound (``thru_z``);
      * an OPENING ``insertUntil`` (`m-temporal-write-019`) has no prior rectangle to
        close, so it is the single bounded INSERT the other two chain around.

    Like the audit-only close it is Family B (full physical row, metamodel-sourced
    column list), so the cross-check is BINDS-only on the DERIVED coordinates ①
    supplies:

      * the inactivating close (the ``update … set out_z = ? where …`` statement) binds
        ``[at, …address…]`` (:func:`write_plan.close_address_binds`) — the observed rectangle's
        own Valid-Time end then the invariant Transaction-Time infinity, IDENTICAL in
        both concurrency modes. A GATED close (`m-temporal-write-024`, optimistic)
        appends the observed rectangle's ``in_z`` LAST. Neither coordinate is present
        in the closing step's own ① row, so both are reconstructed from the case's own
        earlier steps (:func:`_observed_rectangle`); the gate rides the golden directly
        (no ``observedTxStart`` token on the writeSequence step);
      * every chained row opens a fresh Transaction-Time milestone, so its ``in_z``
        bind equals ``at`` and its ``out_z`` bind equals ``infinity``;
      * the chained rows' Valid-Time windows (``from_z`` / ``thru_z``) are EXACTLY
        the successors the split re-opens (:func:`_split_successors`) from ①'s
        ``validFrom`` / ``until`` and the reconstructed rectangle's own bounds, in
        head / middle / tail order;
      * the chained rows are contiguous openings of one Entity naming the same
        members, so they share ONE multi-row INSERT, one row each (`m-sql`
        *Requested ranges*), read apart by :func:`write_plan.insert_value_rows`.

    The domain values are carried, not derived, so they are graded observably by
    ``then.tableState`` in the run rather than restated in ①.
    """
    valid_time = next(a for a in entity.temporal_runtime_axes if a["dimension"] == "valid-time")
    transaction_time = next(
        a for a in entity.temporal_runtime_axes if a["dimension"] == "transaction-time"
    )
    from_z, thru_z = valid_time["start_column"], valid_time["end_column"]
    in_z, out_z = transaction_time["start_column"], transaction_time["end_column"]
    infinity = transaction_time.get("infinity", "infinity")
    full_columns = list(write_column_order(case, entity))
    in_z_pos, out_z_pos = full_columns.index(in_z), full_columns.index(out_z)
    from_z_pos, thru_z_pos = full_columns.index(from_z), full_columns.index(thru_z)

    mutation = step["mutation"]
    windowed = mutation in _UNTIL_MUTATIONS
    at = step.get("at")
    until = step.get("until")
    if at is None:
        raise CaseFailure(
            f"{case.path.name}: a bitemporal rectangle-split step's neutral write input "
            f"(①) MUST carry `at` (the transaction instant → in_z), which is DERIVED, "
            f"never read from the golden."
        )
    if windowed and until is None:
        raise CaseFailure(
            f"{case.path.name}: a `*Until` step's neutral write input (①) MUST carry "
            f"`until` (the Valid-Time window end → thru_z), which is DERIVED, never read "
            f"from the golden."
        )
    # The step's only row, as above: a plural temporal step never reaches here.
    (_columns, pk, _set_cols, _version) = classified[0]
    valid_from = step.get("validFrom")
    if valid_from is None:
        raise CaseFailure(
            f"{case.path.name}: a bitemporal rectangle-split step's ① row MUST carry the "
            f"Valid-Time window start (`validFrom` → {from_z}), which discriminates the "
            f"chained rows."
        )
    if mutation in OPENING_MUTATIONS:
        observed = None
        expected_windows = [(valid_from, until)]
    else:
        observed = _observed_rectangle(case, entity, step, pk)
        observed = observed._replace(tx_start=_gate_start(case, step, observed.tx_start))
        expected_windows = [
            (rectangle.valid_start, rectangle.valid_end)
            for rectangle in _split_successors(mutation, observed, valid_from, until, at)
        ]

    chained_windows: list[tuple[Any, Any]] = []
    inserts = 0
    for statement, binds in zip(step_statements, step_binds, strict=True):
        if "insert into" in statement.lower():
            inserts += 1
            # Each chained milestone opens at fresh Transaction Time [at, infinity).
            rows = insert_value_rows(case, statement, binds)
            assert_write_values(case, [at] * len(rows), [row[in_z_pos] for row in rows], statement)
            assert_write_values(
                case, [infinity] * len(rows), [row[out_z_pos] for row in rows], statement
            )
            chained_windows.extend((row[from_z_pos], row[thru_z_pos]) for row in rows)
            continue
        if observed is None:
            raise CaseFailure(
                f"{case.path.name}: an opening `{mutation}` step has no prior rectangle to "
                f"close, but its golden carries the close {statement!r}."
            )
        # The inactivation: out_z = at on the ADDRESSED rectangle. Whether the close is
        # GATED (optimistic) is decided by the SQL SHAPE — never by a longer bind row —
        # so a close with spurious trailing binds fails as a mismatch rather than being
        # tolerated as gated, and a gated one pairs its single trailing predicate with
        # EXACTLY one trailing bind.
        expected = [at, *close_address_binds(case, entity, pk, observed.valid_end)]
        gated = has_temporal_gate(statement, in_z, dialect)
        if gated:
            expected.append(observed.tx_start)
        placeholders = placeholder_count(statement, dialect)
        if placeholders != len(expected) or len(binds) != len(expected):
            raise CaseFailure(
                f"{case.path.name}: the {'gated' if gated else 'ungated'} bitemporal close "
                f"{statement!r} carries {placeholders} placeholder(s) and {len(binds)} "
                f"bind(s), but its derived shape is {len(expected)} — every close renders "
                f"the address `pk [and tag = ?] and {thru_z} = ? and {out_z} = ?`, and a "
                f"gated close appends the single `and {in_z} = ?` gate."
            )
        assert_write_values(case, expected, binds, statement)

    _assert_split_successor_windows(case, expected_windows, chained_windows, inserts)


def _assert_split_successor_windows(
    case: Case,
    expected_windows: list[tuple[Any, Any]],
    chained_windows: list[tuple[Any, Any]],
    inserts: int,
) -> None:
    """The chained rows' Valid-Time windows are exactly the derived successors, and
    the ``inserts`` statements carrying them are one."""
    matched = len(expected_windows) == len(chained_windows) and all(
        write_value_equal(want_start, got_start) and write_value_equal(want_end, got_end)
        for (want_start, want_end), (got_start, got_end) in zip(
            expected_windows, chained_windows, strict=False
        )
    )
    if not matched:
        raise CaseFailure(
            f"{case.path.name}: the chained rows' Valid-Time windows {chained_windows!r} "
            f"!= the successors the rectangle split re-opens {expected_windows!r} — the "
            f"head / middle / tail windows are DERIVED from ①'s validFrom / until and the "
            f"closed rectangle's own bounds, never read from the golden."
        )
    if inserts > 1:
        raise CaseFailure(
            f"{case.path.name}: the split's {len(chained_windows)} chained milestones are "
            f"contiguous openings of one Entity naming the same members, so they share ONE "
            f"multi-row INSERT (`m-sql` *Requested ranges*, `m-execution` *Flush execution*), "
            f"but its golden renders them as {inserts} INSERTs."
        )


class _Rectangle(NamedTuple):
    """One milestone rectangle: its Valid-Time window and its Transaction-Time start.

    The Transaction-Time END is not carried because only a rectangle still current on
    that axis is addressable — a closed one is history no later step touches.
    """

    valid_start: Any
    valid_end: Any
    tx_start: Any


def _split_successors(
    mutation: str, closed: _Rectangle, valid_from: Any, until: Any, at: Any
) -> tuple[_Rectangle, ...]:
    """The rectangles a rectangle split re-opens at fresh Transaction Time ``at``.

    Every split re-opens the HEAD ``[closed.valid_start, validFrom)``. An ``update`` /
    ``amendUntil`` carries the changed slice on from ``validFrom`` — to ``until`` when
    the write is windowed, otherwise to the closed rectangle's own end — while a
    ``terminate`` / ``terminateUntil`` ends coverage there instead. A windowed split
    restores the TAIL ``[until, closed.valid_end)``, so a plain ``terminate`` is the
    one form that leaves everything from ``validFrom`` onward covered by no current
    rectangle.
    """
    windowed = mutation in _UNTIL_MUTATIONS
    head = _Rectangle(closed.valid_start, valid_from, at)
    changed = (
        ()
        if mutation in _TERMINATE_MUTATIONS
        else (_Rectangle(valid_from, until if windowed else closed.valid_end, at),)
    )
    tail = (_Rectangle(until, closed.valid_end, at),) if windowed else ()
    return (head, *changed, *tail)


def _prior_steps_for_key(
    case: Case, entity: Entity, current_step: dict[str, Any], pk: Any
) -> Iterator[dict[str, Any]]:
    """Every writeSequence step BEFORE *current_step* that mutates *pk* of the
    same Entity, in authored order.

    Both temporal reconstructions replay this same history — the
    Transaction-Time-Only milestone and the bitemporal rectangle — so the filter
    lives here once. A row's key is not authored as such: it is what classifying
    the row against its own mutation yields, which is why the traversal cannot be
    a plain attribute comparison.
    """
    for prior in case.write_sequence:
        if prior is current_step:
            return
        if prior["entity"] != current_step["entity"]:
            continue
        prior_keys = [
            classify_write_row(case, entity, row, mutation=prior["mutation"], opening=True)[1]
            for row in prior.get("rows", [])
        ]
        if any(write_value_equal(prior_pk, pk) for prior_pk in prior_keys):
            yield prior


def _setup_predecessor_insert(
    case: Case, table: PhysicalTable, statement: str, dialect: str
) -> exp.Insert | None:
    failure = f"{case.path.name}: setup predecessor requires one plain INSERT with bound VALUES."
    try:
        parsed = sqlglot.parse(statement, read=sqlglot_dialect(dialect))
    except sqlglot.ParseError as exc:
        raise CaseFailure(failure) from exc
    if len(parsed) != 1 or parsed[0] is None:
        raise CaseFailure(failure)
    tree = parsed[0]
    target = tree.this.this if isinstance(tree.this, exp.Schema) else tree.this
    if not isinstance(target, exp.Table) or not isinstance(target.this, exp.Identifier):
        raise CaseFailure(failure)
    if physical_table_of(target) != table:
        # Multi-table mutations can address aliases instead of physical table names.
        if not isinstance(tree, (exp.Insert, exp.Update, exp.Delete)) or list(
            tree.find_all(exp.Table)
        ) != [target]:
            raise CaseFailure(failure)
        return None
    if not (
        isinstance(tree, exp.Insert)
        and isinstance(tree.this, exp.Schema)
        and isinstance(tree.expression, exp.Values)
        and not target.catalog
    ):
        raise CaseFailure(failure)
    if any(value for key, value in tree.args.items() if key not in ("this", "expression")):
        raise CaseFailure(failure)
    return tree


def _setup_insert_rows(case: Case, entity: Entity, dialect: str) -> Iterator[dict[str, Any]]:
    failure = f"{case.path.name}: setup predecessor INSERT needs distinct columns and bound VALUES."
    view = case.model.storage_layout.entity(entity.canonical_name)
    if view is None:
        raise CaseFailure(failure)
    table = case.placement(dialect).table(view.layout.mapping_owner)
    for entry in case.apply:
        insert = _setup_predecessor_insert(case, table, entry["sql"], dialect)
        if insert is None:
            continue
        columns = insert.this.expressions
        if not all(isinstance(column, exp.Identifier) for column in columns):
            raise CaseFailure(failure)
        names = [column.name if column.quoted else column.name.lower() for column in columns]
        if not names or len(set(names)) != len(names):
            raise CaseFailure(failure)
        binds = list(entry.get("binds", []))
        offset = 0
        for row in insert.expression.expressions:
            if not (
                isinstance(row, exp.Tuple)
                and len(row.expressions) == len(names)
                and all(
                    isinstance(cell, exp.Placeholder) and cell.this is None
                    for cell in row.expressions
                )
            ):
                raise CaseFailure(failure)
            values = binds[offset : offset + len(names)]
            if len(values) != len(names):
                raise CaseFailure(failure)
            offset += len(names)
            yield dict(zip(names, values, strict=True))
        if offset != len(binds):
            raise CaseFailure(failure)


def _observed_milestone_start(
    case: Case, entity: Entity, step: dict[str, Any], pk: Any, dialect: str
) -> Any:
    """The Transaction-Time start of the ONE milestone *step*'s close addresses.

    A Transaction-Time-Only close's gate binds the observed ``in_z``, which the
    closing step's own ① row never carries — that row carries the NEW value. It
    comes from the milestone the case's earlier write steps left current, starting
    from its loaded fixtures and explicit setup INSERTs, never from the golden.
    """
    tx_axis = next(
        axis for axis in temporal_axes(entity.runtime_facts) if axis.dimension == "transaction-time"
    )
    key_member = next(
        attribute["name"] for attribute in entity.attributes if attribute.get("primaryKey")
    )
    starts: list[Any] = []
    if case.load_fixtures:
        # Fixture rows are keyed by MEMBER name, so the axis's declared
        # attributes name them; the open upper bound is the `infinity` literal.
        open_rows = [
            row
            for row in entity.rows
            if write_value_equal(row.get(key_member), pk)
            and write_value_equal(row.get(tx_axis.end.name), "infinity")
        ]
        starts.extend(row.get(tx_axis.start.name) for row in open_rows)
    key_column = entity.attribute_by_name(key_member)["column"]
    discriminator = tag(entity)
    starts.extend(
        row.get(tx_axis.start.column)
        for row in _setup_insert_rows(case, entity, dialect)
        if write_value_equal(row.get(key_column), pk)
        and write_value_equal(row.get(tx_axis.end.column), "infinity")
        and (
            discriminator is None or write_value_equal(row.get(discriminator[0]), discriminator[1])
        )
    )
    current = starts[0] if len(starts) == 1 else None
    for prior in _prior_steps_for_key(case, entity, step, pk):
        # An `insert` opens a milestone and an `update` chains a successor; both
        # leave one current at the step's own instant, and a `terminate` leaves
        # none for a later close to address.
        if _is_milestone_guard(entity, prior):
            continue
        current = None if prior["mutation"] in _TERMINATE_MUTATIONS else prior.get("at")
    if current is None:
        raise CaseFailure(
            f"{case.path.name}: a gated close of {entity.name} pk {pk!r} binds the observed "
            f"{tx_axis.start.name}, but its setup, fixtures and earlier steps do not "
            f"leave exactly one milestone of that key current on Transaction Time."
        )
    return current


def _gate_start(case: Case, step: dict[str, Any], observed: Any) -> Any:
    """The Transaction-Time start *step*'s starting close gates on.

    An observed write's is the ``observed`` start its history leaves. A
    target step's is the ``ifTxStart`` its caller states, which it
    MUST state, and which its history MUST leave as that starting milestone's
    ``in_z`` (`m-case-format`) — a golden graded against the history alone would
    pass whatever token the step carried.
    """
    if not step.get("target"):
        return observed
    stated = step.get("ifTxStart")
    if stated is None:
        raise CaseFailure(
            f"{case.path.name}: a temporal target step MUST state `ifTxStart`, "
            f"the Transaction-Time start its starting close gates on."
        )
    if not write_value_equal(stated, observed):
        raise CaseFailure(
            f"{case.path.name}: a target step states `ifTxStart` {stated!r}, but "
            f"the case's own history leaves its starting milestone at {observed!r}."
        )
    return stated


def _observed_rectangle(case: Case, entity: Entity, step: dict[str, Any], pk: Any) -> _Rectangle:
    """The one current rectangle *step*'s close addresses, reconstructed from ①.

    Neither the address's Valid-Time end nor the optimistic gate's ``in_z`` appears in
    the closing step's own ① row — that row carries the NEW value and the window start
    — so both come from the rectangle the case's earlier steps left current.
    """
    rectangles = _current_rectangles(case, entity, step, pk)
    if len(rectangles) != 1:
        raise CaseFailure(
            f"{case.path.name}: a bitemporal close of pk {pk!r} inactivates the ONE "
            f"rectangle current on Transaction Time, but replaying the earlier "
            f"writeSequence steps leaves {len(rectangles)} — neither its address (the "
            f"observed Valid-Time end) nor its optimistic gate (the observed in_z) can "
            f"be derived from the case's own history."
        )
    return rectangles[0]


def _acquired_start(case: Case, step: dict[str, Any]) -> tuple[Any, Any] | None:
    """The Valid-Time ``[start, end)`` of the rectangle a target
    Bitemporal *step*'s acquisition reads — the one its history leaves current
    holding its ``validFrom`` — or None where the replay leaves no such one."""
    entity = case.model.entity(step["entity"])
    ((_columns, pk, _set_cols, _version),) = (
        classify_write_row(case, entity, row, mutation=step["mutation"], opening=True)
        for row in step["rows"]
    )
    valid_from = step["validFrom"]
    for rectangle in _current_rectangles(case, entity, step, pk):
        if _starts_by(rectangle.valid_start, valid_from) and _ends_after(
            rectangle.valid_end, valid_from
        ):
            return rectangle.valid_start, rectangle.valid_end
    return None


def _starts_by(start: Any, instant: Any) -> bool:
    return dt.datetime.fromisoformat(start) <= dt.datetime.fromisoformat(instant)


def _ends_after(end: Any, instant: Any) -> bool:
    return end == "infinity" or dt.datetime.fromisoformat(end) > dt.datetime.fromisoformat(instant)


def _current_rectangles(
    case: Case, entity: Entity, current_step: dict[str, Any], pk: Any
) -> tuple[_Rectangle, ...]:
    """The rectangles *pk* has current on Transaction Time when *current_step* runs.

    A bitemporal write-sequence case builds its whole history from its own ordered DML
    — the model's fixture rows belong to the as-of READ cases and are not loaded — so
    the state a close addresses is REPLAYED from the earlier steps for the same key: an
    ``insert`` / ``insertUntil`` opens one rectangle over ``[validFrom, until)`` (an
    absent ``until`` meaning the open Valid-Time bound), and a split closes the current
    rectangle and re-opens its surviving slices at the step's own instant.

    Replaying a split needs the single rectangle it closed, so the replay yields nothing
    once a key holds several — the same refusal a step-shaped input forces on any
    tracker, because such a step names no rectangle of its own.
    """
    valid_time = next(a for a in entity.temporal_runtime_axes if a["dimension"] == "valid-time")
    infinity = valid_time.get("infinity", "infinity")
    rectangles: tuple[_Rectangle, ...] = ()
    for prior in _prior_steps_for_key(case, entity, current_step, pk):
        valid_from, until, at = prior.get("validFrom"), prior.get("until"), prior.get("at")
        if prior["mutation"] in OPENING_MUTATIONS:
            opened = _Rectangle(valid_from, infinity if until is None else until, at)
            rectangles = (*rectangles, opened)
            continue
        if len(rectangles) != 1:
            return ()
        rectangles = _split_successors(prior["mutation"], rectangles[0], valid_from, until, at)
    return rectangles


def _execute_sequence(case: Case, db: DatabaseProvider) -> None:
    """Apply the ordered DML golden SQL, then assert the resulting table state.

    This is the observable form of the milestone-chaining write contract (m-temporal-write):
    rather than introspecting the implementation, we APPLY the documented golden
    DML in order and assert the rows it leaves behind — including the current-row
    state where the open bound ``to`` equals native ``infinity``.
    """
    dialect = db.dialect
    execution = CaseExecution(case, db)
    statements = case.golden_statements(dialect)

    guards = set(_milestone_guard_indices(case))
    first_keys = _native_allocation(case, dialect).first_keys

    for index, statement in enumerate(statements):
        binds = case.statement_binds(index, dialect)
        if index in first_keys:
            _assert_reservation(case, execution, index, statement, binds, first_keys[index])
            continue
        affected = execution.execute(statement, binds)
        if index in guards and affected != 1:
            raise CaseFailure(
                f"{case.path.name}: the milestone guard then.statements[{index}] matched "
                f"{affected} row(s), so it proves no milestone; a guard matches exactly the "
                f"one it keeps."
            )

    assert_table_state(case, db, after="the write sequence")


def _milestone_guard_indices(case: Case) -> Iterator[int]:
    written = [
        index for index in range(len(case.golden_entries())) if index not in case.reservations
    ]
    index = 0
    for step in case.write_sequence:
        if _is_milestone_guard(case.model.entity(step["entity"]), step):
            yield written[index]
        index += step.get("statements", 1)
