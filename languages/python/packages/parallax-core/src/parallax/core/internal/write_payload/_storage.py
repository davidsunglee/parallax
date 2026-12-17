from __future__ import annotations

from collections.abc import Callable, Hashable, Iterable, Mapping, Sequence
from dataclasses import dataclass
from operator import itemgetter
from typing import Final, cast

from parallax.core.internal import inheritance, storage_layout
from parallax.core.internal.base import (
    INFINITY,
    JSON,
    STRING,
    InternalError,
    ManagedValue,
    NeutralType,
)
from parallax.core.internal.database_binding import ResolvedBinding
from parallax.core.internal.document_codec import (
    NULL,
    DocumentPatch,
    MemberShape,
    OccurrenceDefinition,
    Present,
    SetScalar,
    SetValueObject,
    apply_prepared_patches,
    assigned_members,
)
from parallax.core.internal.document_codec._document import (
    encode_managed_document,
    encode_managed_many,
    prepare_managed_patches,
)
from parallax.core.internal.document_codec._leaf import encode_managed_scalar_many
from parallax.core.internal.metamodel import (
    AttributeIdentity,
    AttributeMetadata,
    EntityIdentity,
    MemberIdentity,
    Multiplicity,
)
from parallax.core.internal.planned_step.managed_row import occurrence_cells
from parallax.core.internal.planned_step.payload import AssignmentPayload, DocumentPatches
from parallax.core.internal.planned_step.planned_rows import WRITE_PLANNING_FAILED
from parallax.core.internal.planned_step.steps import (
    ExactCount,
    Finite,
    Infinity,
    KeyTarget,
    MilestoneTarget,
    NewLineage,
    NonTemporalConcurrency,
    PlannedAssignments,
    PlannedClose,
    PlannedDelete,
    PlannedStep,
    PlannedTemporalGuard,
    PlannedTemporalRemoval,
    PlannedTemporalRevision,
    PlannedUpdate,
    TemporalConcurrency,
    TemporalGate,
    TemporalUpperBound,
    Versioned,
    VersionGate,
    WriteRow,
)
from parallax.core.internal.storage_layout import (
    ColumnTier,
    DocumentResidentSelection,
    EntityLayoutView,
    InheritanceDiscriminator,
    RelationalDocument,
)

__all__ = [
    "ROW_SLOTS_PER_ENTITY",
    "AssignmentPlacement",
    "EffectShape",
    "EffectSlots",
    "EntityStorage",
    "RowSlots",
    "StorageCatalog",
    "assigned_document",
    "occurrence_document",
]

ROW_SLOTS_PER_ENTITY: Final = 16
"""The most Row Slots one Entity's storage retains, one per presence first
seen, and likewise the most assignment placements and Effect Slots. A row stating a further
combination of optional members is placed for its own statement and not
retained, so the members a writer chooses to state cannot grow what the model
holds."""

# How one Table slot's cell is gathered from a row: a member's own cell, a
# scalar collection's encoded array, an occurrence's encoded document, the
# shared Structured Column, or a value fixed by the slot itself.
_DIRECT, _COLLECTION, _OCCURRENCE, _SHARED, _CONSTANT = range(5)


class StorageCatalog:
    """Where one resolved model stores each member of every Entity owning rows.

    Each Entity's storage is compiled the first time a write of it asks and
    kept for the catalog's lifetime, so a catalog costs nothing per Entity the
    model declares but never writes.
    """

    __slots__ = ("_entities", "_layouts", "_resolved")

    def __init__(self, resolved: ResolvedBinding) -> None:
        self._resolved = resolved
        self._layouts = storage_layout.storage_layout_facet_of(resolved.meta)
        self._entities: dict[EntityIdentity, EntityStorage] = {}

    def entity(self, identity: EntityIdentity) -> EntityStorage:
        storage = self._entities.get(identity)
        if storage is None:
            view = self._layouts.entity(identity)
            if view is None:
                raise InternalError(
                    WRITE_PLANNING_FAILED, f"{identity.name!r}: write target has no effective table"
                )
            table = self._resolved.table(view.layout.mapping_owner).sql
            unique = frozenset(
                attribute
                for key in inheritance.secondary_unique_keys(self._resolved.meta, identity)
                for attribute in key.attributes
            )
            storage = self._entities[identity] = EntityStorage(view, table, unique)
        return storage


class _Slot:
    """One Table slot as a write stores it: its contributor, physical Column,
    gathering kind, the member position it gathers from where it gathers one,
    and the scalar type it binds at or the value it fixes."""

    __slots__ = ("column", "contributor", "document", "fact", "kind", "position")

    def __init__(
        self,
        contributor: Hashable,
        column: str,
        kind: int,
        position: int,
        fact: object,
        document: bool,
    ) -> None:
        self.contributor = contributor
        self.column = column
        self.kind = kind
        self.position = position
        self.fact = fact
        self.document = document


@dataclass(frozen=True, slots=True)
class EffectShape:
    """What every effect sharing one grouped effect has alike: its step kind,
    Entity, and key Attributes, the members its assignments name as a
    ``presence`` mask over the Entity's members — which fixes where each
    assigned value lands, in a Column of its own or at a path of the shared
    Structured Column — the version or Transaction-Time start Attribute it
    gates on, ``None`` where it is ungated, and for a milestone address each
    As-Of Axis end it names, in order, with whether each effect binds its own
    bound there or every effect shares the open Transaction-Time end."""

    kind: type[PlannedStep]
    entity: EntityIdentity
    key: tuple[AttributeIdentity, ...]
    presence: int
    gate: AttributeIdentity | None
    ends: tuple[tuple[AttributeIdentity, bool], ...] = ()


class EntityStorage:
    """One Entity's Table Layout, compiled for writing: its resolved table's SQL
    reference, each slot in Table Layout order, the document-resident members of
    its shared Structured Column, the Row Slots of each presence first seen, at most
    :data:`ROW_SLOTS_PER_ENTITY` of them, and likewise the Effect Slots of each
    effect shape first seen."""

    __slots__ = (
        "_assignments",
        "_effects",
        "_open_end",
        "_rows",
        "_unique",
        "entity",
        "interval_members",
        "residents",
        "scalars",
        "slots",
        "table",
        "view",
    )

    def __init__(
        self, view: EntityLayoutView, table: str, unique: frozenset[AttributeIdentity]
    ) -> None:
        self.view = view
        self.entity = view.entity
        self.table = table
        selection = view.member_selection
        bindings = selection.bindings
        members = selection.shape.members
        resident = view.document_residents
        self.residents = None if resident is None else _Residents(resident.shape, resident)
        slots: list[_Slot] = []
        intervals: set[AttributeIdentity] = set()
        for column_slot in view.columns:
            contributor = column_slot.contributor
            column = column_slot.column.name
            if isinstance(contributor, AttributeIdentity):
                position = selection.index[contributor]
                attribute = cast("AttributeMetadata", bindings[position])
                if column_slot.tier is ColumnTier.TEMPORAL:
                    intervals.add(contributor)
                if column_slot.tier is ColumnTier.DOCUMENT:
                    slots.append(
                        _Slot(contributor, column, _COLLECTION, position, attribute.type, True)
                    )
                else:
                    slots.append(
                        _Slot(contributor, column, _DIRECT, position, attribute.type, False)
                    )
            elif isinstance(contributor, InheritanceDiscriminator):
                discriminator = view.discriminator
                if discriminator is None:  # pragma: no cover - a discriminator slot owns its tag
                    raise ValueError(f"{view.entity.canonical}: discriminator slot has no tag")
                slots.append(_Slot(contributor, column, _CONSTANT, -1, discriminator.value, False))
            elif isinstance(contributor, RelationalDocument):
                if resident is None:  # pragma: no cover - a Relational Document slot owns residency
                    raise ValueError(
                        f"{view.entity.canonical}: Relational Document slot has no resident "
                        "selection"
                    )
                slots.append(_Slot(contributor, column, _SHARED, -1, None, True))
            else:
                position = selection.index[contributor]
                slots.append(
                    _Slot(contributor, column, _OCCURRENCE, position, members[position], True)
                )
        self.slots: tuple[_Slot, ...] = tuple(slots)
        self.interval_members: frozenset[AttributeIdentity] = frozenset(intervals)
        self.scalars: frozenset[AttributeIdentity] = frozenset(
            binding.identity
            for binding in bindings
            if isinstance(binding, AttributeMetadata) and binding.identity not in intervals
        )
        self._rows: dict[int, RowSlots] = {}
        self._assignments: dict[int, AssignmentPlacement] = {}
        self._effects: dict[EffectShape, EffectSlots] = {}
        self._unique = unique
        constraints = view.layout.temporal_constraints
        self._open_end: object = (
            None if constraints is None else constraints.transaction_axis.end.contributor
        )

    def row_slots(self, presence: int) -> RowSlots:
        """The Row Slots of every row stating exactly the members ``presence``
        names."""
        slots = self._rows.get(presence)
        if slots is None:
            slots = RowSlots(self, presence)
            if len(self._rows) < ROW_SLOTS_PER_ENTITY:
                self._rows[presence] = slots
        return slots

    def effect_shape(self, step: PlannedStep) -> EffectShape | None:
        """The shape of the effects ``step`` may share a grouped effect with,
        ``None`` where it runs alone.

        An update or delete of one key expecting an exact count is shaped, and
        so is every close, revision, removal, and guard of one milestone. One
        assigning a member of a unique key other than the primary key runs
        alone, since a value it hands from one object to another must be
        released in authored order.
        """
        assignments: PlannedAssignments | None = None
        ends: tuple[tuple[AttributeIdentity, bool], ...] = ()
        match step:
            case PlannedUpdate(
                target=KeyTarget(key_values=(_,)) as target, affected_rows=ExactCount()
            ):
                assignments = step.assignments
            case PlannedDelete(
                target=KeyTarget(key_values=(_,)) as target, affected_rows=ExactCount()
            ):
                pass
            case PlannedClose(target=target) | PlannedTemporalRevision(target=target):
                assignments = step.assignments
                ends = self._milestone_ends(target)
            case PlannedTemporalRemoval(target=target) | PlannedTemporalGuard(target=target):
                ends = self._milestone_ends(target)
            case _:
                return None
        presence = 0
        if assignments is not None:
            index = self.view.member_selection.index
            unique = self._unique
            for identity in assignments.attributes:
                position = index.get(identity)
                if position is None or identity in unique:
                    return None
                presence |= 1 << position
            for identity in assignments.value_objects:
                presence |= 1 << index[identity]
        return EffectShape(
            type(step),
            self.entity,
            target.key_attributes,
            presence,
            _gate_attribute(step.concurrency),
            ends,
        )

    def _milestone_ends(
        self, target: MilestoneTarget
    ) -> tuple[tuple[AttributeIdentity, bool], ...]:
        open_end = self._open_end
        return tuple(
            [
                (attribute, attribute != open_end or not isinstance(bound, Infinity))
                for attribute, bound in zip(target.end_attributes, target.end_values, strict=True)
            ]
        )

    def effect_slots(self, shape: EffectShape) -> EffectSlots:
        """The source columns a grouped effect of ``shape`` binds."""
        slots = self._effects.get(shape)
        if slots is None:
            slots = EffectSlots(self, shape)
            if len(self._effects) < ROW_SLOTS_PER_ENTITY:
                self._effects[shape] = slots
        return slots

    def assignment_placement(self, slots: int) -> AssignmentPlacement:
        """The placement of the cells a revising statement assigns at the
        slots whose indices the ``slots`` mask names."""
        placement = self._assignments.get(slots)
        if placement is None:
            placement = AssignmentPlacement(self, slots)
            if len(self._assignments) < ROW_SLOTS_PER_ENTITY:
                self._assignments[slots] = placement
        return placement


class _Residents:
    """The document-resident members of one shared Structured Column, in
    canonical logical placement order: each one's member position, identity,
    and path, aligned with ``shape``."""

    __slots__ = ("identities", "paths", "positions", "shape")

    def __init__(self, shape: MemberShape, resident: DocumentResidentSelection) -> None:
        identities = resident.member_selection.identities
        self.shape = shape
        self.positions: tuple[int, ...] = resident.positions
        self.identities: tuple[MemberIdentity, ...] = tuple(
            identities[position] for position in resident.positions
        )
        self.paths: tuple[tuple[str, ...], ...] = tuple(
            placement.path for placement in resident.placements
        )


def _part(slot: _Slot, presence: int) -> tuple[int, int, object] | None:
    """How a row stating ``presence`` stores ``slot``'s cell, ``None`` where it
    stores none there."""
    kind = slot.kind
    position = slot.position
    if kind in (_SHARED, _CONSTANT):
        return kind, 0, slot.fact
    if presence >> position & 1:
        return kind, _packed(presence, position), slot.fact
    if kind == _COLLECTION:
        return _CONSTANT, 0, ()
    if (
        kind == _OCCURRENCE
        and cast("OccurrenceDefinition", slot.fact).multiplicity is Multiplicity.MANY
    ):
        return _CONSTANT, 0, ()
    return None


def _element_type(slot: _Slot) -> NeutralType:
    """The Neutral Type every cell ``slot`` stores shares."""
    if slot.kind == _DIRECT:
        return cast("NeutralType", slot.fact)
    return JSON if slot.document else STRING


def _packed(presence: int, position: int) -> int:
    """The index of member ``position``'s cell in a row stating ``presence``."""
    return (presence & ((1 << position) - 1)).bit_count()


def _gather(indices: Sequence[int]) -> Callable[[tuple[object, ...]], tuple[object, ...]]:
    """A gather answering a tuple of the cells at ``indices``, whatever their
    number: ``itemgetter`` answers one cell bare and takes no empty index."""
    match len(indices):
        case 0:
            return _nothing
        case 1:
            (index,) = indices
            return lambda cells: (cells[index],)
        case _:
            return cast("Callable[[tuple[object, ...]], tuple[object, ...]]", itemgetter(*indices))


def _nothing(_cells: tuple[object, ...]) -> tuple[object, ...]:
    return ()


class RowSlots:
    """The cells every row of one Entity stating exactly ``presence`` stores,
    in Table Layout slot order, and how each is gathered from such a row.

    An unstated nullable Column is left out rather than bound null; an unstated
    `many` stores ``[]``, and the shared Structured Column is stored by every
    row (`m-write-payload` *Row assembly*).
    """

    __slots__ = (
        "_document",
        "_gather",
        "_occurrences",
        "_parts",
        "_residents",
        "columns",
        "contributors",
        "documents",
        "element_types",
        "entity",
        "presence",
        "shared_document",
        "table",
        "types",
    )

    def __init__(self, storage: EntityStorage, presence: int) -> None:
        self.entity = storage.entity
        self.presence = presence
        self.table = storage.table
        contributors: list[Hashable] = []
        columns: list[str] = []
        types: list[NeutralType | None] = []
        documents: list[bool] = []
        element_types: list[NeutralType] = []
        parts: list[tuple[int, int, object]] = []
        occurrences: list[tuple[int, int, Hashable]] = []
        placed = 0
        self.shared_document: int | None = None
        self._residents = residents = storage.residents
        self._document: tuple[int, ...] = ()
        for slot in storage.slots:
            part = _part(slot, presence)
            if part is None:
                continue
            if part[0] == _SHARED:
                self.shared_document = len(parts)
                resident = cast("_Residents", residents)
                self._document = tuple(
                    _packed(presence, member) if presence >> member & 1 else -1
                    for member in resident.positions
                )
                placed += sum(1 for index in self._document if index >= 0)
            elif slot.position >= 0 and presence >> slot.position & 1:
                placed += 1
                if part[0] == _OCCURRENCE:
                    occurrences.append((len(parts), slot.position, slot.contributor))
            parts.append(part)
            contributors.append(slot.contributor)
            columns.append(slot.column)
            types.append(cast("NeutralType", slot.fact) if slot.kind == _DIRECT else None)
            documents.append(slot.document)
            element_types.append(_element_type(slot))
        if placed != presence.bit_count():
            raise InternalError(
                WRITE_PLANNING_FAILED,
                f"{storage.entity.canonical}: a planned member occupies no Column of the "
                "target's Table Layout",
            )
        self.contributors: tuple[Hashable, ...] = tuple(contributors)
        self.columns: tuple[str, ...] = tuple(columns)
        self.types: tuple[NeutralType | None, ...] = tuple(types)
        self.documents: tuple[bool, ...] = tuple(documents)
        self.element_types: tuple[NeutralType, ...] = tuple(element_types)
        direct = all(kind == _DIRECT for kind, _, _ in parts)
        self._gather = _gather([index for _, index, _ in parts]) if direct else None
        self._parts: tuple[tuple[int, int, object], ...] = tuple(parts)
        self._occurrences: tuple[tuple[int, int, Hashable], ...] = tuple(occurrences)

    def cells(self, write_row: WriteRow) -> tuple[object, ...]:
        """``write_row``'s persisted cells, aligned with :attr:`contributors`.

        ``write_row`` states exactly :attr:`presence`, and every ordinary cell
        it holds was already admitted, so its cells are gathered as they are
        and its documents encoded unchecked.
        """
        row = write_row.row
        cells = row.cells
        gather = self._gather
        if gather is not None:
            return gather(cells)
        absent = row.selection.absent
        stored: list[object] = []
        for kind, index, fact in self._parts:
            if kind == _DIRECT:
                stored.append(cells[index])
            elif kind == _CONSTANT:
                stored.append(fact)
            elif kind == _COLLECTION:
                value = cells[index]
                stored.append(
                    encode_managed_scalar_many(
                        cast("NeutralType", fact),
                        () if value is None else cast("Iterable[ManagedValue]", value),
                    )
                )
            elif kind == _OCCURRENCE:
                value = cells[index]
                stored.append(
                    None
                    if value is None
                    else occurrence_document(cast("OccurrenceDefinition", fact), value, absent)
                )
            else:
                stored.append(self._shared_document(write_row, cells, absent))
        carried = self.retained(write_row) if self._occurrences else None
        if carried is not None:
            for part, position, _ in self._occurrences:
                document = cast("Mapping[int, object]", carried).get(position)
                if document is not None:
                    stored[part] = document
        return tuple(stored)

    def retained(self, write_row: WriteRow) -> object | None:
        """The stored state ``write_row`` carries that its members cannot
        express, keyed as its predecessor's: under `Columns` the stored
        document of each Value Object Column the row does not execute whose
        predecessor held keys its shape does not declare, by member position,
        so the row stores that document rather than re-encoding its value;
        ``None`` where there is none, and for a Table with a shared Structured
        Column, whose own cell carries every key (:meth:`_shared_document`)."""
        origin = write_row.origin
        if self.shared_document is not None or isinstance(origin, NewLineage):
            return None
        documents = origin.predecessor.document
        if documents is None:
            return None
        executed = write_row.executed
        held = cast("Mapping[int, object]", documents)
        kept = {
            position: held[position]
            for _, position, contributor in self._occurrences
            if position in held and contributor not in executed
        }
        return kept or None

    def column_cells(self, rows: Sequence[tuple[object, ...]]) -> tuple[list[object], ...]:
        """``rows``' cells as one new list per slot, in row order.

        Each row holds the cells :meth:`cells` gathered, its documents already
        encoded, so a column is read straight out of the rows and a value the
        slot fixes is repeated rather than read.
        """
        count = len(rows)
        return tuple(
            [
                [fact] * count if kind == _CONSTANT else list(map(itemgetter(index), rows))
                for index, (kind, _, fact) in enumerate(self._parts)
            ]
        )

    def _shared_document(
        self, write_row: WriteRow, cells: tuple[object, ...], absent: object
    ) -> object:
        """One row's shared Structured Column, given where its state came from.

        A row succeeding a milestone whose observation retained the
        predecessor's raw document is that document patched at the members the
        row executes alone, so every key it carries outside them survives the
        close-and-insert, a key a newer application version wrote included
        (`m-document-codec`, `m-planned-step`). An executed member is written
        whatever it assigns, so an executed occurrence replaces its stored
        subtree whole. Without a retained document the row's own complete
        member set composes the document, a member it omits absent there.
        """
        residents = cast("_Residents", self._residents)
        origin = write_row.origin
        if isinstance(origin, NewLineage) or origin.predecessor.document is None:
            return encode_managed_document(
                residents.shape,
                tuple(absent if index < 0 else cells[index] for index in self._document),
                absent,
            )
        document = origin.predecessor.document
        executed = write_row.executed
        if not executed:
            return document
        patches: list[DocumentPatch] = []
        for member, index, identity, path in zip(
            residents.shape.members,
            self._document,
            residents.identities,
            residents.paths,
            strict=True,
        ):
            if index < 0 or identity not in executed:
                continue
            value = cells[index]
            if isinstance(member, OccurrenceDefinition):
                patches.append(
                    SetValueObject(
                        path, None if value is None else occurrence_document(member, value, absent)
                    )
                )
            else:
                patches.append(SetScalar(path, NULL if value is None else Present(value)))
        if not patches:
            return document
        return apply_prepared_patches(document, prepare_managed_patches(residents.shape, patches))


def _gate_attribute(
    concurrency: NonTemporalConcurrency | TemporalConcurrency,
) -> AttributeIdentity | None:
    match concurrency:
        case Versioned(attribute=attribute, gate=VersionGate()):
            return attribute
        case TemporalGate(start_attribute=attribute):
            return attribute
        case _:
            return None


type _MilestoneEffect = (
    PlannedClose | PlannedTemporalRevision | PlannedTemporalRemoval | PlannedTemporalGuard
)


def _upper_bound(bound: TemporalUpperBound) -> object:
    return bound.instant if isinstance(bound, Finite) else INFINITY


class EffectSlots:
    """The source columns a grouped effect of one :class:`EffectShape` binds:
    each key Attribute's, then each As-Of Axis end's its effects bind their own
    bound at, then the gate's, then one per cell its assignments place in Table
    Layout slot order — the shared Structured Column's holding each effect's
    assigned members as one mapping.
    """

    __slots__ = (
        "_documents",
        "_keyed",
        "assignment_sources",
        "element_types",
        "end_sources",
        "entity",
        "gate_source",
        "key_sources",
        "kind",
        "parameter_count",
    )

    def __init__(self, storage: EntityStorage, shape: EffectShape) -> None:
        selection = storage.view.member_selection
        bindings = selection.bindings
        presence = shape.presence

        def attribute_type(identity: AttributeIdentity) -> NeutralType:
            return cast("AttributeMetadata", bindings[selection.index[identity]]).type

        types: list[NeutralType] = [attribute_type(identity) for identity in shape.key]
        self.key_sources: tuple[int, ...] = tuple(range(len(types)))
        end_sources: list[int | None] = []
        for attribute, sourced in shape.ends:
            if sourced:
                end_sources.append(len(types))
                types.append(attribute_type(attribute))
            else:
                end_sources.append(None)
        self.end_sources: tuple[int | None, ...] = tuple(end_sources)
        self.gate_source: int | None = None
        if shape.gate is not None:
            self.gate_source = len(types)
            types.append(attribute_type(shape.gate))
        sources: list[int] = []
        documents: list[bool] = []
        removal = 0
        for slot in storage.slots:
            kind = slot.kind
            if kind == _SHARED:
                residents = cast("_Residents", storage.residents)
                if not any(presence >> position & 1 for position in residents.positions):
                    continue
                removal = int(
                    any(
                        presence >> position & 1
                        and member.nullable
                        and member.multiplicity is not Multiplicity.MANY
                        for position, member in zip(
                            residents.positions, residents.shape.members, strict=True
                        )
                    )
                )
                documents.append(True)
                sources.append(len(types))
                types.append(JSON)
            elif kind != _CONSTANT and presence >> slot.position & 1:
                documents.append(False)
                sources.append(len(types))
                types.append(_element_type(slot))
        self.kind = shape.kind
        self._keyed = shape.kind is PlannedUpdate or shape.kind is PlannedDelete
        self.entity = storage.entity
        self.assignment_sources: tuple[int, ...] = tuple(sources)
        self.element_types: tuple[NeutralType, ...] = tuple(types)
        self._documents: tuple[bool, ...] = tuple(documents)
        tag = 0 if storage.view.discriminator is None else 1
        shared_ends = end_sources.count(None)
        self.parameter_count = len(types) + tag + shared_ends + removal

    def gather(
        self,
        columns: Sequence[list[object]],
        step: PlannedStep,
        payload: AssignmentPayload | None,
    ) -> None:
        """Append ``step``'s cell to each of ``columns``, one list per source
        column: each key value, axis end, and observed version or
        Transaction-Time start read from the step, and each assigned cell from
        its payload — the assigned-members mapping of its patches where the
        shared Structured Column is patched. Every cell is read before any is
        appended, so ``columns`` gain a whole row or nothing."""
        if self._keyed:
            keyed = cast("PlannedUpdate | PlannedDelete", step)
            cells = list(cast("KeyTarget", keyed.target).key_values[0])
            if self.gate_source is not None:
                gate = cast("VersionGate", cast("Versioned", keyed.concurrency).gate)
                cells.append(gate.observed_version)
        else:
            milestone = cast("_MilestoneEffect", step)
            target = milestone.target
            cells = list(target.key_values)
            ends = target.end_values
            for index, source in enumerate(self.end_sources):
                if source is not None:
                    cells.append(_upper_bound(ends[index]))
            if self.gate_source is not None:
                cells.append(cast("TemporalGate", milestone.concurrency).observed_start)
        if self._documents:
            values = cast("AssignmentPayload", payload).values
            for cell, document in zip(values, self._documents, strict=True):
                cells.append(
                    assigned_members(cast("DocumentPatches", cell).patches) if document else cell
                )
        if len(cells) != len(columns):
            raise InternalError(
                WRITE_PLANNING_FAILED,
                f"{self.entity.canonical}: a grouped effect gathers one cell per source column",
            )
        for column, cell in zip(columns, cells, strict=True):
            column.append(cell)


class AssignmentPlacement:
    """Where the cells one revising statement assigns land, for one set of the
    Entity's slots, in Table Layout slot order."""

    __slots__ = ("columns", "contributors", "documents", "types")

    def __init__(self, storage: EntityStorage, slots: int) -> None:
        placed = [slot for index, slot in enumerate(storage.slots) if slots >> index & 1]
        self.contributors: tuple[Hashable, ...] = tuple(slot.contributor for slot in placed)
        self.columns: tuple[str, ...] = tuple(slot.column for slot in placed)
        self.types: tuple[NeutralType | None, ...] = tuple(
            cast("NeutralType", slot.fact) if slot.kind == _DIRECT else None for slot in placed
        )
        self.documents: tuple[bool, ...] = tuple(slot.document for slot in placed)


def occurrence_document(definition: OccurrenceDefinition, value: object, absent: object) -> object:
    """One stated Value Object occurrence's positional cell as its stored
    document, encoded unchecked."""
    if definition.multiplicity is Multiplicity.MANY:
        return encode_managed_many(
            definition.shape, cast("Sequence[Sequence[object]]", value), absent
        )
    return encode_managed_document(definition.shape, cast("Sequence[object]", value), absent)


def assigned_document(definition: OccurrenceDefinition, value: object) -> object:
    """One assigned Value Object member's value as its stored document,
    encoded unchecked; ``None`` for a null one, which its own Column stores as
    SQL NULL and a shared Structured Column as JSON null at its path."""
    if value is None:
        return None
    cells, absent = occurrence_cells(value, definition)
    return occurrence_document(definition, cells, absent)
