from __future__ import annotations

from collections.abc import Callable, Iterator, Mapping
from dataclasses import dataclass
from typing import Protocol, cast

from parallax.core._execution._unit_work.evidence import (
    ParticipationToken,
    ReadEvidence,
    RetainedObservation,
)
from parallax.core.internal import concurrency, inheritance, temporal_read
from parallax.core.internal.concurrency import ExplicitVersion, TransactionTimeVersion
from parallax.core.internal.entity._construction_input import ABSENT
from parallax.core.internal.entity._layout import EntityLayout
from parallax.core.internal.metamodel import AttributeIdentity, EntityIdentity, Metamodel
from parallax.core.internal.planned_step import (
    EntityStateRow,
    ObjectKey,
    ObjectStateKey,
    PredecessorRow,
    StateObservation,
    TemporalObservation,
    VersionObservation,
    object_state_key_from_observation,
)
from parallax.core.internal.temporal_read import (
    NON_TEMPORAL,
    Bitemporal,
    Pin,
    TemporalFacet,
    TransactionTimeOnly,
)

__all__ = [
    "ReadEvidenceByFetchedRow",
    "ReadEvidenceContext",
    "RecordedFetchedRows",
    "defer_read_evidence",
]


@dataclass(frozen=True, slots=True)
class _ReadEvidenceFetchedRow:
    """One Page fetched row's observation provenance, pending its judged state.

    ``node`` is the Page fetched row this row was recorded as, which is how
    the evidence built from it reaches the value that fetched row becomes.
    ``entity`` is the row's own resolved concrete Entity. ``document`` is the
    raw Structured Column under Relational Document Layout, held as the dialect
    transferred it and read only, or under `Columns` layout the stored
    documents of its occurrences holding undeclared keys
    (:class:`PredecessorRow` owns that contract).

    It holds neither a raw driver row nor a materialized node, so an observation
    outlives the read that produced it without pinning either.
    """

    node: int
    entity: EntityIdentity
    document: object | None


type _PendingObservation = int | _ReadEvidenceFetchedRow


class RecordedFetchedRows:
    """What one Page read records for the write side while its rows are still live.

    Fetched-row references paired with their row provenance, recorded through
    :meth:`observe_fetched_row`: each receives its members only from the judged,
    Page-owned Entity State, and :func:`defer_read_evidence` is the only
    consumer. A fetched row whose state turns out to carry a finding is recorded
    like any other and simply resolves to no origin.
    """

    __slots__ = ("_rows",)

    def __init__(self) -> None:
        self._rows: list[_PendingObservation] = []

    def observe_fetched_row(
        self,
        node: int,
        entity: EntityIdentity,
        document: object | None,
    ) -> None:
        """Record a fetched row whose columns will come from its judged Entity State."""
        self._rows.append(
            node if document is None else _ReadEvidenceFetchedRow(node, entity, document)
        )


type ReadEvidenceByFetchedRow = Mapping[int, ReadEvidence]
"""The Read Evidence each observed fetched row's value carries, keyed by that
fetched row's own index in the read's sealed Page.

Only the read can build this pairing: it alone holds the row and the
fetched row it was recorded as at the same time, and by the time a lifecycle
publishes the value the row is gone."""


class ReadEvidenceContext(Protocol):
    """What a writable attempt's observing read files into, satisfied
    structurally.

    A read needs exactly four things from a transaction — the participation
    its reads stamp, the freshness its rows were acquired at, the chance to
    answer evidence it already holds for a state this read saw again, and the
    registration of each evidence it publishes — so it names those four rather
    than the whole scope. Only a writable attempt's read has one; every other
    read collects no Read Evidence at all.
    """

    @property
    def participation(self) -> ParticipationToken: ...

    @property
    def freshness(self) -> int: ...

    def retain(
        self, observation: RetainedObservation, /, *, read_at: int | None = None
    ) -> RetainedObservation: ...

    def register_read_evidence(self, evidence: ReadEvidence, /, *, read_at: int) -> None: ...


type _Locator = ExplicitVersion | TransactionTimeOnly | Bitemporal
"""The owner object that says what evidence a row carries: its family's shared
explicit version, or its family's shared Temporal Shape."""


def _released_callback(*_args: object) -> None:
    raise RuntimeError("all deferred read evidence have already resolved")


class _DeferredReadEvidenceMap(Mapping[int, ReadEvidence]):
    """Evidence retained only after its page-owned Entity State is judged valid.

    The pass holds the three family-fact owners by reference until every
    origin resolves, and each retained row keeps only the owner object its
    family's evidence is read through.

    The evidence context's freshness is captured when the pass is built — while the read
    that acquired its rows runs — so evidence a fetched row builds later is
    judged against the state those rows had, not against whatever this
    transaction wrote in between.
    """

    __slots__ = (
        "_admitted",
        "_entity",
        "_evidence_context",
        "_families",
        "_observations",
        "_participation",
        "_pass_states",
        "_pin",
        "_primary_key",
        "_read_at",
        "_resolved",
        "_resolved_count",
        "_temporal",
        "_versioning",
    )

    def __init__(
        self,
        meta: Metamodel,
        observations: RecordedFetchedRows,
        admitted: Callable[[int], tuple[EntityLayout, tuple[object, ...]] | None],
        entity: Callable[[int], EntityIdentity],
        primary_key: Callable[[int], object | None],
        *,
        evidence_context: ReadEvidenceContext,
        pin: Pin,
    ) -> None:
        self._families = inheritance.inheritance_facet_of(meta)
        self._versioning = concurrency.concurrency_facet_of(meta)
        self._temporal = temporal_read.temporal_facet_of(meta)
        retained: list[_PendingObservation] = [
            pending
            if not isinstance(pending, _ReadEvidenceFetchedRow)
            or isinstance(self._versioning.version_source(pending.entity), TransactionTimeVersion)
            else pending.node
            for pending in observations._rows  # pyright: ignore[reportPrivateUsage] - same-module transfer
        ]
        self._observations = retained
        self._admitted = admitted
        self._entity = entity
        self._primary_key = primary_key
        self._evidence_context = evidence_context
        self._participation = evidence_context.participation
        self._read_at = evidence_context.freshness
        # One observed state, one retained observation within this pass, so two
        # fetched rows of one row answer one claim exactly as graph aliases do.
        self._pass_states: dict[ObjectStateKey, RetainedObservation] = {}
        self._pin = pin
        self._resolved: list[ReadEvidence | None] = [None] * len(retained)
        self._resolved_count = 0

    def __getitem__(self, key: int) -> ReadEvidence:
        try:
            resolved = self._resolved[key]
        except IndexError:
            raise KeyError(key) from None
        if resolved is None:
            self._resolve_evidence(key)
            resolved = self._resolved[key]
        if resolved is None:
            raise KeyError(key)
        return resolved

    def __iter__(self) -> Iterator[int]:
        return (index for index, origin in enumerate(self._resolved) if origin is not None)

    def __len__(self) -> int:
        return self._resolved_count

    def _resolve_evidence(self, key: int) -> None:
        try:
            pending = self._observations[key]
        except IndexError:  # pragma: no cover - publication requests Page fetched row indices only
            raise KeyError(key) from None
        entity = self._entity(key) if isinstance(pending, int) else pending.entity
        self._observations[key] = key
        locator: _Locator
        match self._versioning.version_source(entity):
            case None:
                return
            case ExplicitVersion() as version:
                locator = version
            case TransactionTimeVersion():
                locator = self._temporal_shape(entity)
            case _:
                self._resolve_unversioned(key, entity)
                return
        admitted = self._admitted(key)
        # Invalid roots suppress their complete origin map before this callback.
        if admitted is None:  # pragma: no cover
            return
        layout, member_row = admitted
        document = None if isinstance(pending, int) else pending.document
        self._publish_evidence(
            key,
            _retain_observed(
                layout,
                member_row,
                document,
                locator,
                participation=self._participation,
                pass_states=self._pass_states,
                evidence_context=self._evidence_context,
                read_at=self._read_at,
                pin=self._pin,
            ),
        )

    def _resolve_unversioned(self, key: int, entity: EntityIdentity) -> None:
        """An unversioned Non-Temporal row's origin, which names its object and
        observes no state."""
        primary_key = self._primary_key(key)
        view = self._families.entity(entity)
        # Conforming roots carry identity, and the facet covers every accepted Entity.
        if primary_key is None or view is None:  # pragma: no cover
            return
        self._publish_evidence(
            key,
            ReadEvidence.from_single_primary_key(
                entity, view.primary_key.identity.name, primary_key, self._participation
            ),
        )

    def _temporal_shape(self, entity: EntityIdentity) -> TransactionTimeOnly | Bitemporal:
        shape = self._temporal.shape(entity)
        if not isinstance(shape, TransactionTimeOnly | Bitemporal):  # pragma: no cover
            raise RuntimeError(f"{entity.canonical}: a Transaction-Time key has no temporal shape")
        return shape

    def _publish_evidence(self, key: int, evidence: ReadEvidence) -> None:
        self._evidence_context.register_read_evidence(evidence, read_at=self._read_at)
        self._resolved[key] = evidence
        self._resolved_count += 1
        if self._resolved_count == len(self._observations):
            self._release_inputs()

    def _release_inputs(self) -> None:
        self._observations.clear()
        self._pass_states.clear()
        self._admitted = cast(
            "Callable[[int], tuple[EntityLayout, tuple[object, ...]] | None]", _released_callback
        )
        self._entity = cast("Callable[[int], EntityIdentity]", _released_callback)
        self._primary_key = cast("Callable[[int], object | None]", _released_callback)
        self._evidence_context = cast("ReadEvidenceContext", None)
        self._families = cast("inheritance.InheritanceFacet", None)
        self._versioning = cast("concurrency.ConcurrencyFacet", None)
        self._temporal = cast("TemporalFacet", None)


def defer_read_evidence(
    meta: Metamodel,
    observations: RecordedFetchedRows,
    admitted: Callable[[int], tuple[EntityLayout, tuple[object, ...]] | None],
    entity: Callable[[int], EntityIdentity],
    primary_key: Callable[[int], object | None],
    *,
    evidence_context: ReadEvidenceContext,
    pin: Pin,
) -> ReadEvidenceByFetchedRow:
    """A mapping that retains evidence as valid judged states become reachable
    (`m-concurrency`; ADR 0013; `m-unit-work` "Observation lifetime").

    Each fetched row's Read Evidence resolves when first read. Versioned and
    temporal evidence comes from the Entity State the Page judged for that
    fetched row (``admitted``), viewed by declared member name, and is retained
    only once that state is reachable and valid.

    Evidence is addressed by the exact state it is about
    (:func:`~parallax.core.internal.planned_step.object_state_key_from_observation`), so a
    second read of one primary key that resolves to a different version or milestone
    is evidence about the row it saw rather than an overwrite of the first read's.
    The identity half is the :class:`~parallax.core.internal.planned_step.ObjectKey` a later
    keyed write computes, over the row's own resolved concrete Entity (never
    family-normalized to the root), which is what ``tx.amend(copy)`` resolves
    its instance's class to.

    An unversioned Non-Temporal row observes no state, yet still yields a Read
    Origin naming the object and the participation its read licensed, which is
    the whole of what an effective-Locking write asks of it.

    Each evidence is registered with ``evidence_context`` as it resolves, before
    any value carrying it is usable, together with the freshness the read
    captured.

    ``pin`` is the read's whole-graph as-of coordinate and no part of the
    evidence, so two pins selecting one milestone retain one state. Each hint of
    a temporal row carries it instead, where it answers whether the value may be
    written at all rather than which state a write settles against.

    ``evidence_context`` is what the participating attempt files evidence
    into. It supplies the
    participation each hint carries and answers evidence it already holds for a
    state this read saw again.

    Under Relational Document Layout a temporal observation also retains the
    row's raw Structured Column, so a successor is patched from what the row
    held rather than rebuilt from the members this model declares; under
    `Columns` layout it retains each Value Object Column whose stored document
    holds undeclared keys, which a successor carries as stored.
    """
    return _DeferredReadEvidenceMap(
        meta,
        observations,
        admitted,
        entity,
        primary_key,
        evidence_context=evidence_context,
        pin=pin,
    )


def _retain_observed(
    layout: EntityLayout,
    member_row: tuple[object, ...],
    document: object | None,
    locator: _Locator,
    *,
    participation: ParticipationToken,
    pass_states: dict[ObjectStateKey, RetainedObservation],
    evidence_context: ReadEvidenceContext,
    read_at: int,
    pin: Pin,
) -> ReadEvidence:
    object_key, observation, key = _observed_state(
        layout, member_row[layout.primary_key[0]], member_row, document, locator
    )
    held = pass_states.get(key)
    if held is None:
        held = evidence_context.retain(
            RetainedObservation(key, observation, participation), read_at=read_at
        )
        pass_states[key] = held
    observed_pin = None if isinstance(locator, ExplicitVersion) else pin
    return ReadEvidence(layout.concrete, object_key, participation, held, observed_pin)


def _observed_state(
    layout: EntityLayout,
    primary_key: object,
    member_row: tuple[object, ...],
    document: object | None,
    locator: _Locator,
) -> tuple[ObjectKey, StateObservation, ObjectStateKey]:
    """One judged row's object, the evidence its family's ``locator`` reads off
    it, and the exact state that evidence is about.

    The object is the row's own concrete Entity paired with ``primary_key``
    under the name of the family key at its layout position. An
    explicit-version family is Non-Temporal by formation, so its observed state
    key reads no Temporal Shape.
    """
    key_member = cast("AttributeIdentity", layout.members[layout.primary_key[0]])
    object_key = ObjectKey(layout.concrete, ((key_member.name, primary_key),))
    if isinstance(locator, ExplicitVersion):
        members = EntityStateRow.over_declared_members(
            layout.member_selection, member_row, absent=ABSENT
        )
        observation: StateObservation = VersionObservation(
            observed_version=cast("int", members[locator.attribute.name])
        )
        return (
            object_key,
            observation,
            object_state_key_from_observation(object_key, observation, NON_TEMPORAL),
        )
    observation = _temporal_observation(layout, member_row, document)
    return (
        object_key,
        observation,
        object_state_key_from_observation(object_key, observation, locator),
    )


def _temporal_observation(
    layout: EntityLayout, member_row: tuple[object, ...], document: object | None
) -> TemporalObservation:
    """The :class:`TemporalObservation` a materialized TEMPORAL row licenses: its
    complete Predecessor Row.

    The Predecessor Row retains EVERY applicable member ``member_row`` carries —
    scalars, value-object documents, the primary key, and both axis intervals —
    because temporal expansion carries members the authored mutation never
    mentioned, and because the close's own address and gate are read off the same
    observed row rather than from separate per-axis fields. The bounds are the
    only members every consumer names; the rest ride through as the payload a
    chained or split successor carries forward (`m-temporal-write` "head/tail old
    values"; `m-value-object` "the document rides every chained/split row
    whole").

    ``member_row`` is the judged positional state, aligned to ``layout``'s
    member selection, and it is retained by reference: nothing here copies,
    renders, or re-keys it. Every value passes through EXACTLY as the row
    carries it, which for a scalar or interval column is exactly what the port
    returned (a real
    ``timestamptz`` column may be a driver-native ``datetime.datetime`` or the
    native-infinity sentinel, never pre-rendered to a wire string here) — the
    SAME driver-native-passthrough contract every other temporal bind already
    carries; wire-rendering for REPORTING is the conformance ADAPTER's own
    boundary concern (`parallax.conformance.engine._json_bind`), never this
    seam's.

    ``document`` is the row's raw Structured Column under Relational Document
    Layout, or under `Columns` layout its Value Object Columns holding
    undeclared keys, which the Predecessor Row retains beside — never among —
    those members, so a successor built from it keeps keys no member declares.
    """
    return TemporalObservation(
        predecessor=PredecessorRow.over_row(layout.member_selection, member_row, document, ABSENT)
    )
