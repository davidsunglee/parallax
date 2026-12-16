from __future__ import annotations

from dataclasses import dataclass

from parallax.core._execution._unit_work._errors import VERSION_UNOBSERVED
from parallax.core._execution._unit_work.flush_facts import FlushFacts
from parallax.core._execution._unit_work.preparation import (
    PreparedKeyedInstruction,
)
from parallax.core._execution._unit_work.strategy import AuditDecoration
from parallax.core._execution._unit_work.write_items import (
    CollapsedInsert,
    CollapsedWrite,
    InsertionAuthorized,
    KeyedInsert,
    LicensedWrite,
    NonTemporalOrderedWrite,
    StateObserved,
    UnversionedLocked,
    VersionConditioned,
)
from parallax.core._execution._unit_work.write_plan import SettledWrite
from parallax.core.internal.base import Int32, Int64, InternalError, UsageError, integer_bounds
from parallax.core.internal.concurrency import INITIAL_VERSION, ConcurrencyFacet, next_version
from parallax.core.internal.inheritance import InheritanceEntityView, InheritanceFacet
from parallax.core.internal.metamodel import AttributeIdentity, CompiledEntity, EntityIdentity
from parallax.core.internal.planned_step.keys import VersionedObjectStateKey
from parallax.core.internal.planned_step.managed_row import ManagedRow
from parallax.core.internal.planned_step.observe import StateObservation, VersionObservation
from parallax.core.internal.planned_step.planned_rows import (
    WRITE_PLANNING_FAILED,
    entity_view,
    key_target,
    planned_assignments,
    planned_row,
)
from parallax.core.internal.planned_step.steps import (
    FAILED_PRECONDITION,
    NEW_LINEAGE,
    UNGATED,
    UNVERSIONED,
    ExactCount,
    NonTemporalConcurrency,
    PlannedAssignments,
    PlannedDelete,
    PlannedInsert,
    PlannedUpdate,
    Versioned,
    VersionGate,
    WriteRow,
    adopt_planned_assignments,
    shortfall_classification,
)
from parallax.core.internal.planned_step.write_effects import BoundRange

__all__ = [
    "NonTemporalSettlement",
    "require_observed_version",
]


@dataclass(frozen=True, slots=True)
class NonTemporalFacts:
    """Every semantic fact one non-temporal mutation settles about its TARGET,
    whatever the verb does to it — decided once per keyed instruction, by Write
    Settlement alone.

    Everything here is a value some producer emitted for THIS mutation: the
    facet's compiled view of the target and the Attribute the Concurrency
    Facet names as its explicit version. No producer is among them, so building a
    step from these facts settles no further decision.

    What is deliberately absent is the row's own observed version: a keyed
    write settles with it, but it is not a fact about the mutation.
    """

    entity: CompiledEntity
    view: InheritanceEntityView
    version_attribute: AttributeIdentity | None


def _advance_version(
    view: InheritanceEntityView, attribute: AttributeIdentity, observed: int
) -> int:
    member = view.applicable_attribute(attribute.name)
    assert member is not None and isinstance(member.type, Int32 | Int64)
    _, maximum = integer_bounds(member.type)
    produced = next_version(observed, maximum=maximum)
    if produced is None:
        raise UsageError(
            "version-exhausted",
            f"{view.entity.canonical}: {attribute.name} cannot advance from version {observed} "
            f"beyond its maximum {maximum}",
        )
    return produced


def _non_temporal_concurrency(
    version_attr: AttributeIdentity | None, observed_version: int | None, gated: bool
) -> NonTemporalConcurrency:
    """The settled concurrency decision one addressed non-temporal write
    carries, given the already-decided ``gated`` fact — the version analogue
    of a temporal close's own gate.

    An unversioned target has nothing to gate on. A versioned one binds its
    observation as a gate when gated and records an explicit `Ungated`
    decision otherwise, whose shared read lock is what makes the write correct
    instead.
    """
    if version_attr is None or observed_version is None:
        return UNVERSIONED
    gate = VersionGate(observed_version=observed_version) if gated else UNGATED
    return Versioned(attribute=version_attr, gate=gate)


type _AddressedWrite = (
    CollapsedWrite
    | LicensedWrite[StateObserved | UnversionedLocked | InsertionAuthorized | VersionConditioned]
)
"""A Non-Temporal write of rows that already exist."""


class NonTemporalSettlement:
    """Write Settlement of every ordered write of a Non-Temporal object
    (`m-unit-work`): an insert opens new lineages, and any other write
    revises or deletes existing rows.

    Built once per accepted Metamodel by the Write Planner, over the
    Inheritance and Concurrency facets it reads. What one flush shares
    arrives with each write it settles.
    """

    __slots__ = ("_families", "_versioning")

    def __init__(self, families: InheritanceFacet, versioning: ConcurrencyFacet) -> None:
        self._families = families
        self._versioning = versioning

    def settle(self, item: NonTemporalOrderedWrite, flush: FlushFacts) -> SettledWrite:
        """``item``'s settled steps and completion.

        Its target's facts are settled once, whichever representation the
        write arrived as: which members the family makes applicable, and
        which Attribute (if any) carries the optimistic version. What only a
        write of existing rows settles is added by :meth:`_addressed`.
        """
        entity = item.target
        facts = NonTemporalFacts(
            entity=entity,
            view=entity_view(self._families, entity),
            version_attribute=self._versioning.version_attribute(entity.identity),
        )
        if isinstance(item, (KeyedInsert, CollapsedInsert)):
            bound = BoundRange(steps=(_insert(facts, item.instruction, flush.audit),))
        else:
            bound = self._addressed(item, facts, flush)
        return SettledWrite.from_bound(bound, source_evidence=item.source_evidence)

    def _addressed(
        self, item: _AddressedWrite, facts: NonTemporalFacts, flush: FlushFacts
    ) -> BoundRange:
        """One ordered write of existing objects, one per row: its steps and
        completion.

        A write advances from the version its source observed, or, in place
        of it, from the protected state its source's authority reaches, the
        version this attempt's own writes left a row it inserted at, or the
        version a caller's condition requires — each continued through what
        the flush's earlier stages advanced it to, since the write was admitted
        against the state standing before them; a gate binding that caller's
        condition classifies its shortfall as the condition failing. A
        versioned update advances the state it starts from and a deletion
        destroys every object it addresses; an unversioned write changes each
        object it addresses without advancing anything.
        """
        instruction = item.instruction
        entity = instruction.target
        own_version: int | None = None
        conditioned = False
        observation: StateObservation | None = None
        if isinstance(item, CollapsedWrite):
            objects = item.object_keys
        else:
            objects = (item.object_key,)
            authority = item.authority
            if isinstance(authority, StateObserved):
                observation = authority.retained_observation.evidence
            scope = item.claim_scope
            if isinstance(scope, VersionedObjectStateKey):
                own_version = flush.continuation.version(scope).version
            conditioned = isinstance(authority, VersionConditioned)
        gated = self._versioning.gates(entity.identity, flush.preference)
        version = facts.version_attribute
        key = facts.view.primary_key.identity
        target = key_target(entity, (key,), instruction.rows)
        affected = ExactCount(
            expected=len(instruction.rows),
            on_shortfall=(
                FAILED_PRECONDITION
                if conditioned and gated
                else shortfall_classification(observing=version is not None, gated=gated)
            ),
        )
        observed = own_version
        if observation is not None or observed is None:
            initial = _observed_version(entity, instruction, version, observation)
            if observed is None:
                observed = initial
        concurrency = _non_temporal_concurrency(version, observed, gated)
        state = None
        if observed is not None:
            (target_object,) = objects
            state = VersionedObjectStateKey(target_object, observed)
        changed = objects if state is None else (state,)

        if instruction.mutation == "delete":
            deletion = PlannedDelete(
                entity=entity.identity,
                target=target,
                concurrency=concurrency,
                affected_rows=affected,
            )
            return BoundRange(steps=(deletion,), changed=changed, destroyed=objects)

        assignments = _addressed_assignments(key, instruction.rows[0])
        advanced = ()
        if state is not None and version is not None:
            produced = _advance_version(facts.view, version, state.version)
            assignments = adopt_planned_assignments(
                {**assignments.attributes, version: produced}, assignments.value_objects
            )
            advanced = ((state, produced),)
        update = PlannedUpdate(
            entity=entity.identity,
            target=target,
            assignments=assignments,
            concurrency=concurrency,
            affected_rows=affected,
        )
        return BoundRange(
            steps=(flush.audit.decorate_update(update),), changed=changed, advanced=advanced
        )


def _insert(
    facts: NonTemporalFacts, instruction: PreparedKeyedInstruction, audit: AuditDecoration
) -> PlannedInsert:
    """One keyed insert as its rows, each opening a new lineage.

    An insert observes nothing, gates on nothing, and addresses nothing, so
    the only fact it takes from the mutation beyond its target is the
    version a new lineage opens at — and an unversioned target opens at no
    version, so it asks the strategy for no arithmetic either.
    """
    version = (
        None if facts.version_attribute is None else (facts.version_attribute, INITIAL_VERSION)
    )
    entries = tuple(
        audit.finalize_row(WriteRow(row=planned_row(row, version), origin=NEW_LINEAGE))
        for row in instruction.rows
    )
    return PlannedInsert(entity=facts.entity.identity, entries=entries)


def _addressed_assignments(key: AttributeIdentity, row: ManagedRow) -> PlannedAssignments:
    """The replacement values an addressed update writes, before its version
    overlay.

    Key members address the write rather than change it, so they never appear
    among the assignments. A multi-row update reaching here is one the batching
    strategy collapsed, and it collapses only a run assigning identical values to
    every key (`m-unit-work` keeps incompatible writes in separate steps), so
    the first row settles the whole step's assignments. Every admitted write
    is single-row, so no multi-row update arrives here any other way.
    """
    return planned_assignments(row, without=1 << row.selection.members.index[key])


def _observed_version(
    entity: CompiledEntity,
    instruction: PreparedKeyedInstruction,
    version_attr: AttributeIdentity | None,
    observation: StateObservation | None,
) -> int | None:
    """The version an addressed write against a versioned row advances
    from, or ``None`` for an unversioned target.

    The observation is required under both strategies, because the
    framework never issues a resolving read on behalf of a keyed write.

    A returned version therefore came off an observed write, which
    wraps exactly one row — so the Key Target the caller builds from
    ``instruction.rows`` is a singleton whenever this returns a version to
    advance from or gate on (`m-unit-work`: a Version Gate requires a
    singleton Key Target). The alternative — one row's observed version
    licensing every key a merged statement addresses — is unconstructable
    rather than merely unreached.

    An unversioned target has no version to advance from AND is entitled to
    no observation at all, so an observation arriving for one is refused
    rather than dropped: this is the model-aware half of the rule
    :class:`~parallax.core._execution._unit_work.write_items.StateObserved`
    delegates here, and discarding the evidence instead would be the
    silently-unobserved mode `m-unit-work` forbids.
    """
    if version_attr is None:
        _require_unobserved(entity, instruction.mutation, observation)
        return None
    return require_observed_version(entity.identity, observation)


def require_observed_version(entity: EntityIdentity, observation: StateObservation | None) -> int:
    """The version a keyed update or delete of an explicitly versioned row of
    ``entity`` advances from; refused with :data:`VERSION_UNOBSERVED` where the
    write reached settlement observing none."""
    if not isinstance(observation, VersionObservation):
        raise UsageError(
            VERSION_UNOBSERVED,
            f"{entity.name}: a keyed update/delete of a versioned row requires the version its "
            "source observed (a prior find) — the framework never issues an implicit "
            "resolving read on behalf of a keyed write",
        )
    return observation.observed_version


def _require_unobserved(
    entity: CompiledEntity, mutation: str, observation: StateObservation | None
) -> None:
    """Refuse ``observation`` when the target it arrived for is entitled to none.

    Reached only once the caller has established that the target is neither
    temporal nor versioned, which is the one shape `m-unit-work` declares
    observationless ("unversioned Non-Temporal writes have no observation",
    absence structural). Whether a write may hold evidence at all needs the
    model, so the admitted write, a keyed
    :class:`~parallax.core._execution._unit_work.write_items.StateObserved`
    write, can only refuse the instruction-local half and
    delegate this half to the model-aware settlement. This is that delegation:
    every write that IS settled crosses it, whatever produced it, so a
    producer that resolves evidence a target cannot carry is told rather than
    quietly stripped.

    Settled is the whole reach of that guarantee. Coalescing and no-op
    elimination run first, and a write they retire — folded into a pending
    insert, cancelled against one, or eliminated as a key-only no-op — is never
    settled at all. Nothing is
    stripped there either: the write itself is gone, so its observation gates,
    advances, and attributes nothing.
    """
    if observation is None:
        return
    raise InternalError(
        WRITE_PLANNING_FAILED,
        f"{entity.identity.name!r}: an unversioned Non-Temporal {mutation!r} carries no Write "
        "Observation, yet one was resolved for it — absence is structural (m-unit-work "
        "'unversioned Non-Temporal writes have no observation'), and settling this write "
        "would discard the evidence rather than gate or advance anything with it",
    )
