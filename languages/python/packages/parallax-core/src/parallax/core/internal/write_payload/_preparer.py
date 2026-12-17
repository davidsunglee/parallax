from __future__ import annotations

from collections.abc import Hashable, Iterator, Mapping
from itertools import chain
from typing import cast

from parallax.core.internal.base import InternalError, ManagedValue, NeutralType
from parallax.core.internal.database_binding import ResolvedBinding
from parallax.core.internal.document_codec import (
    NULL,
    DocumentPatch,
    MemberShape,
    OccurrenceDefinition,
    Present,
    SetScalar,
    SetValueObject,
    persisted_document_equal,
)
from parallax.core.internal.document_codec._document import prepare_managed_patches
from parallax.core.internal.document_codec._leaf import encode_managed_scalar_many
from parallax.core.internal.metamodel import (
    AttributeIdentity,
    EntityIdentity,
    ValueObjectIdentity,
)
from parallax.core.internal.planned_step.managed_row import ManagedRow
from parallax.core.internal.planned_step.payload import (
    AssignmentPayload,
    DocumentPatches,
    EffectSlots,
    RowPayload,
    RowSlots,
)
from parallax.core.internal.planned_step.planned_rows import WRITE_PLANNING_FAILED
from parallax.core.internal.planned_step.steps import (
    PlannedAssignments,
    PlannedStep,
    WriteRow,
)
from parallax.core.internal.storage_layout import ColumnTier, RelationalDocument
from parallax.core.internal.write_payload._storage import (
    EffectShape,
    EntityStorage,
    StorageCatalog,
    assigned_document,
)

__all__ = ["LayoutPayloadPreparer"]


class LayoutPayloadPreparer:
    """The write payload preparer of one accepted Metamodel under its binding.

    Every member is placed where the model's Storage Layout puts it and encoded
    by the document codec, so lowering only renders and binds what this
    answers. Nothing here chooses authority, preservation, or topology.
    """

    __slots__ = ("_comparisons", "_storage")

    def __init__(self, resolved: ResolvedBinding) -> None:
        self._storage = StorageCatalog(resolved)
        self._comparisons: dict[EntityIdentity, _Comparison] = {}

    def row_slots(self, entity: EntityIdentity, presence: int) -> RowSlots:
        return self._storage.entity(entity).row_slots(presence)

    def row(self, entity: EntityIdentity, write_row: WriteRow) -> RowPayload:
        slots = self.row_slots(entity, write_row.row.presence)
        return RowPayload(slots=slots, source=write_row, values=slots.cells(write_row))

    def effect_shape(self, step: PlannedStep) -> EffectShape | None:
        return self._storage.entity(step.entity).effect_shape(step)

    def effect_slots(self, entity: EntityIdentity, shape: Hashable) -> EffectSlots:
        if not isinstance(shape, EffectShape) or shape.entity != entity:
            raise InternalError(
                WRITE_PLANNING_FAILED,
                f"{entity.canonical}: an effect shape names the Effect Slots of its own Entity",
            )
        return self._storage.entity(entity).effect_slots(shape)

    def assignments(
        self, entity: EntityIdentity, assignments: PlannedAssignments
    ) -> AssignmentPayload:
        storage = self._storage.entity(entity)
        slots, values = _assignment_cells(storage, assignments)
        return AssignmentPayload(
            entity=entity,
            assignments=assignments,
            placement=storage.assignment_placement(slots),
            values=values,
        )

    def proven_unequal_non_interval(
        self, entity: EntityIdentity, left: WriteRow, right: WriteRow
    ) -> bool:
        """Whether some scalar member both rows state persists differently.

        Each Attribute both finalized rows hold a resolved value for is
        compared as stored: a managed value is exact at its Neutral Type, so
        values that differ are stored differently whether the member has a
        Column of its own or lives in the shared document. A scalar
        collection's managed tuple is exact element by element in order, so
        the same holds for it. Interval members, members only one row states,
        and occurrences decide nothing here.
        """
        # A member either row executes is where neighbours usually differ, so it
        # is compared before the rest; an executed occurrence is no scalar and
        # its lookups miss.
        scalars = self._storage.entity(entity).scalars
        left_row, right_row = left.row, right.row
        for identity in chain(left.executed, right.executed, _stated_attributes(left_row)):
            if identity not in scalars:  # an interval member or an occurrence
                continue
            value = left_row.cell(identity)
            other = right_row.cell(identity)
            if value is left_row.selection.absent or other is right_row.selection.absent:
                continue
            if value != other:
                return True
        return False

    def equal_non_interval(self, left: RowPayload, right: RowPayload) -> bool:
        """Whether both complete prepared rows persist identical cells outside
        their temporal interval.

        A row that leaves some Column to the database's default establishes no
        known state and so equals nothing.
        """
        if left.entity != right.entity:
            return False
        cells = self._comparison(left.entity).cells
        if len(left.values) != len(cells) or len(right.values) != len(cells):
            return False
        for (slot, kind, shape), contributor, other_contributor, value, other in zip(
            cells,
            left.contributors,
            right.contributors,
            left.values,
            right.values,
            strict=True,
        ):
            if (
                contributor != other_contributor
                or contributor != slot
                or not _cell_equal(kind, shape, value, other)
            ):
                return False
        return True

    def rebound(self, payload: RowPayload, write_row: WriteRow) -> RowPayload:
        source = payload.source
        entity = payload.entity
        intervals = self._storage.entity(entity).interval_members
        row = write_row.row
        before = source.row
        index = row.selection.members.index
        if (
            write_row.origin is not source.origin
            or write_row.executed is not source.executed
            or row.selection is not before.selection
            or row.presence != before.presence
            or any(
                cell is not other and before.selection.members.identities[position] not in intervals
                for (position, cell), other in zip(before.stated_cells(), row.cells, strict=True)
            )
        ):
            raise InternalError(
                WRITE_PLANNING_FAILED,
                f"{entity.name!r}: prepared cells rebind only to a row stating what they were "
                "prepared from outside its temporal interval",
            )
        return RowPayload(
            slots=payload.slots,
            source=write_row,
            values=tuple(
                row.at(index[contributor])
                if isinstance(contributor, AttributeIdentity) and contributor in intervals
                else value
                for contributor, value in zip(payload.contributors, payload.values, strict=True)
            ),
        )

    def _comparison(self, entity: EntityIdentity) -> _Comparison:
        comparison = self._comparisons.get(entity)
        if comparison is None:
            comparison = self._comparisons[entity] = _Comparison(self._storage.entity(entity))
        return comparison


_INTERVAL, _DOCUMENT, _EXACT = range(3)


type _CellShape = MemberShape | OccurrenceDefinition | None


class _Comparison:
    """How one Table's persisted cells compare, resolved once per preparer:
    each slot's contributor, how its cell compares, and the shape a document
    cell's declared members compare under."""

    __slots__ = ("cells",)

    def __init__(self, storage: EntityStorage) -> None:
        cells: list[tuple[Hashable, int, _CellShape]] = []
        residents = storage.residents
        for column, slot in zip(storage.view.columns, storage.slots, strict=True):
            shape: _CellShape = None
            if column.tier is ColumnTier.TEMPORAL:
                kind = _INTERVAL
            elif column.tier is ColumnTier.DOCUMENT:
                kind = _DOCUMENT
                if isinstance(slot.fact, OccurrenceDefinition):
                    shape = slot.fact
                elif isinstance(column.contributor, RelationalDocument) and residents is not None:
                    shape = residents.shape
            else:
                kind = _EXACT
            cells.append((column.contributor, kind, shape))
        self.cells = tuple(cells)


def _assignment_cells(
    storage: EntityStorage, assignments: PlannedAssignments
) -> tuple[int, tuple[object, ...]]:
    """The slots ``assignments`` writes, as a mask of their indices, and the
    persisted value each stores there, in Table Layout slot order.

    A revising statement writes only what it assigns: the shared Structured
    Column takes the ordered prepared patches of its assigned paths, so every key
    it does not name survives, and an assigned occurrence replaces its whole
    subtree at its own path whatever its cardinality. Every assigned value was
    admitted before planning placed it here, so its encoding judges nothing.
    """
    attributes = assignments.attributes
    value_objects = assignments.value_objects
    values: list[object] = []
    slots = 0
    matched = 0
    for index, slot in enumerate(storage.slots):
        contributor = slot.contributor
        if isinstance(contributor, AttributeIdentity):
            if contributor not in attributes:
                continue
            value: object = attributes[contributor]
            if slot.document:
                value = _collection_cell(cast("NeutralType", slot.fact), value)
        elif isinstance(contributor, ValueObjectIdentity):
            if contributor not in value_objects:
                continue
            value = assigned_document(
                cast("OccurrenceDefinition", slot.fact), value_objects[contributor]
            )
        elif isinstance(contributor, RelationalDocument) and storage.residents is not None:
            patches = _resident_patches(storage, attributes, value_objects)
            if not patches:
                continue
            matched += len(patches) - 1
            value = DocumentPatches(prepare_managed_patches(storage.residents.shape, patches))
        else:
            continue
        matched += 1
        slots |= 1 << index
        values.append(value)
    if matched != len(attributes) + len(value_objects):  # pragma: no cover - planning places it
        raise InternalError(
            WRITE_PLANNING_FAILED,
            f"{storage.entity.canonical}: a planned member occupies no Column of the target's "
            "Table Layout",
        )
    return slots, tuple(values)


def _resident_patches(
    storage: EntityStorage,
    attributes: Mapping[AttributeIdentity, object],
    value_objects: Mapping[ValueObjectIdentity, object],
) -> list[DocumentPatch]:
    """The patches writing each assigned document-resident member at its path,
    in canonical logical placement order — the order the in-memory patch and the
    equivalent path-patched statement both apply left to right
    (`m-storage-layout`).

    An assigned ``None`` removes the member's key, the stored form of no value.
    """
    residents = storage.residents
    assert residents is not None  # a shared Structured Column owns residency
    patches: list[DocumentPatch] = []
    for member, identity, path in zip(
        residents.shape.members, residents.identities, residents.paths, strict=True
    ):
        if isinstance(member, OccurrenceDefinition):
            if identity in value_objects:
                patches.append(
                    SetValueObject(
                        path,
                        assigned_document(
                            member, value_objects[cast("ValueObjectIdentity", identity)]
                        ),
                    )
                )
        elif identity in attributes:
            raw = attributes[cast("AttributeIdentity", identity)]
            patches.append(SetScalar(path, NULL if raw is None else Present(raw)))
    return patches


def _collection_cell(element_type: NeutralType, value: object) -> object:
    """A scalar collection's own structured Column: its encoded array, with the
    null a stored row may carry read as the empty collection it denotes."""
    elements = () if value is None else cast("tuple[ManagedValue, ...]", value)
    return encode_managed_scalar_many(element_type, elements)


def _stated_attributes(row: ManagedRow) -> Iterator[AttributeIdentity]:
    """The scalar members ``row`` states, in member order."""
    members = row.selection.members
    identities = members.identities
    for position in row.positions():
        if position >= members.attribute_count:
            return
        yield cast("AttributeIdentity", identities[position])


def _cell_equal(kind: int, shape: _CellShape, value: object, other: object) -> bool:
    if kind == _INTERVAL:
        return True
    if kind == _DOCUMENT:
        return persisted_document_equal(value, other, shape)
    return value == other
