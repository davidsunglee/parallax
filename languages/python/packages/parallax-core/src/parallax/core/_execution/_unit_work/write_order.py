from __future__ import annotations

from bisect import bisect_left
from collections.abc import Callable, Iterable, Sequence
from dataclasses import dataclass, field
from heapq import heappop, heappush
from operator import attrgetter
from typing import Final

from parallax.core._execution._unit_work.instructions import (
    ASSIGNMENT_MUTATIONS,
    REPLACE_MUTATIONS,
)
from parallax.core._execution._unit_work.keys import FamilyKey, family_key
from parallax.core._execution._unit_work.write_items import (
    ComposedBitemporalOpening,
    ComposedTemporalWrite,
    ComposedWrite,
    KeyedInsert,
    WriteKind,
)
from parallax.core.internal import inheritance, relationship, temporal_read
from parallax.core.internal.metamodel import (
    EntityIdentity,
    IndexIdentity,
    MemberIdentity,
    Metamodel,
)
from parallax.core.internal.planned_step.managed_row import ManagedRow

__all__ = [
    "FlushStage",
    "ReferenceRemoved",
    "RowInserted",
    "ValueReleased",
    "WriteAction",
    "WriteActions",
    "WriteBatch",
    "WriteOrderRules",
    "WritePositions",
    "place_writes",
]


@dataclass(frozen=True, slots=True, eq=False)
class RowInserted:
    """A row of the Non-Temporal family ``family`` was inserted, which a later
    write giving a reference to that family a value must follow."""

    family: EntityIdentity


@dataclass(frozen=True, slots=True, eq=False)
class ReferenceRemoved:
    """A reference to a row of the Non-Temporal family ``family`` may have been
    removed, which a later deletion in that family must follow."""

    family: EntityIdentity


@dataclass(frozen=True, slots=True, eq=False)
class ValueReleased:
    """A value of the declared unique key ``key`` may have been released,
    which a later write that may take one must follow."""

    key: IndexIdentity


type WriteAction = RowInserted | ReferenceRemoved | ValueReleased
"""Something a write does that a later write may have to follow (`m-unit-work`
*Authored write order*). One model's rules hold one instance of each, so
actions compare by identity. That two writes write one object is the
remaining reason, which their family key answers."""


@dataclass(frozen=True, slots=True)
class WriteActions:
    """The actions one write ``performs`` and those it ``follows``: a later
    write must follow an earlier one when it follows an action the earlier one
    performs, or when both write one object."""

    performs: tuple[WriteAction, ...] = ()
    follows: tuple[WriteAction, ...] = ()


NO_ACTIONS: Final = WriteActions()


@dataclass(frozen=True, slots=True)
class _Reference:
    """One reference an Entity's rows hold to a Non-Temporal family: the member
    holding it and the actions that name the family."""

    member: MemberIdentity
    inserted: RowInserted
    removed: ReferenceRemoved


@dataclass(frozen=True, slots=True)
class _UniqueKey:
    """One declared unique key other than the primary key: its members and the
    action naming it."""

    members: tuple[MemberIdentity, ...]
    released: ValueReleased


@dataclass(frozen=True, slots=True)
class _EntityOrder:
    """What one Entity's writes perform and follow: the action its insertions
    perform and the one its deletions follow, where its family is
    Non-Temporal; the references its rows hold to Non-Temporal families; its
    declared unique keys; and whether each of its writes may take a value of
    every key, as a Bitemporal write splitting coverage does."""

    inserted: RowInserted | None
    deletion_follows: ReferenceRemoved | None
    references: tuple[_Reference, ...]
    unique: tuple[_UniqueKey, ...]
    takes_every_key: bool
    removes: tuple[WriteAction, ...] = field(init=False)
    orders_nothing: bool = field(init=False)

    def __post_init__(self) -> None:
        object.__setattr__(
            self,
            "removes",
            (
                *(reference.removed for reference in self.references),
                *(key.released for key in self.unique),
            ),
        )
        object.__setattr__(
            self,
            "orders_nothing",
            self.inserted is None
            and self.deletion_follows is None
            and not self.references
            and not self.unique,
        )


class WriteOrderRules:
    """The actions each write of one model performs and follows, read from the
    model's declared relationships and unique keys and from the members the
    write assigns, never from comparing one row's values with another's
    (`m-unit-work` *Authored write order*).

    A composed write does what each of its parts does: a temporal composition
    what each window's write does, and a Bitemporal opening its insertion and
    every write its insertion authorized.
    """

    __slots__ = (
        "_entities",
        "_families",
        "_family_actions",
        "_model",
        "_relationships",
        "_released",
        "_temporal",
    )

    def __init__(self, model: Metamodel) -> None:
        self._model = model
        self._families = inheritance.inheritance_facet_of(model)
        self._relationships = relationship.relationship_facet_of(model)
        self._temporal = temporal_read.temporal_facet_of(model)
        self._entities: dict[EntityIdentity, _EntityOrder] = {}
        self._family_actions: dict[EntityIdentity, tuple[RowInserted, ReferenceRemoved]] = {}
        self._released: dict[IndexIdentity, ValueReleased] = {}
        for entity in model.entities:
            self._compile(entity.identity)

    def actions(self, write: ComposedWrite) -> WriteActions:
        """What ``write`` performs and follows."""
        identity = write.target.identity
        order = self._entities[identity]
        if order.orders_nothing:
            return NO_ACTIONS
        performs: dict[WriteAction, None] = {}
        follows: dict[WriteAction, None] = {}
        _parts(order, write, performs, follows)
        if order.takes_every_key:
            for key in order.unique:
                follows[key.released] = None
        if not performs and not follows:
            return NO_ACTIONS
        return WriteActions(tuple(performs), tuple(follows))

    def _compile(self, entity: EntityIdentity) -> None:
        own = self._non_temporal_family(entity)
        references: list[_Reference] = []
        for reference in self._relationships.references(entity) or ():
            target = self._non_temporal_family(reference.target)
            if target is not None:
                inserted, removed = self._actions_of(target)
                references.append(_Reference(reference.attribute, inserted, removed))
        unique = tuple(
            _UniqueKey(key.attributes, self._value_released(key.identity))
            for key in inheritance.secondary_unique_keys(self._model, entity)
        )
        inserted, removed = (None, None) if own is None else self._actions_of(own)
        self._entities[entity] = _EntityOrder(
            inserted=inserted,
            deletion_follows=removed,
            references=tuple(references),
            unique=unique,
            takes_every_key=isinstance(self._temporal.shape(entity), temporal_read.Bitemporal),
        )

    def _non_temporal_family(self, entity: EntityIdentity) -> EntityIdentity | None:
        """``entity``'s family root where the family is Non-Temporal; a temporal
        one's references and removals are not ordered."""
        if isinstance(
            self._temporal.shape(entity),
            temporal_read.TransactionTimeOnly | temporal_read.Bitemporal,
        ):
            return None
        view = self._families.entity(entity)
        if view is None:  # pragma: no cover - the facet covers every accepted Entity
            raise ValueError(f"{entity.canonical}: the model declares no such entity")
        return view.root

    def _actions_of(self, family: EntityIdentity) -> tuple[RowInserted, ReferenceRemoved]:
        held = self._family_actions.get(family)
        if held is None:
            held = self._family_actions[family] = (RowInserted(family), ReferenceRemoved(family))
        return held

    def _value_released(self, key: IndexIdentity) -> ValueReleased:
        held = self._released.get(key)
        if held is None:
            held = self._released[key] = ValueReleased(key)
        return held


def _parts(
    order: _EntityOrder,
    write: ComposedWrite,
    performs: dict[WriteAction, None],
    follows: dict[WriteAction, None],
) -> None:
    """Gather what each part of ``write`` performs and follows."""
    match write:
        case KeyedInsert():
            _inserted(order, write.instruction.rows[0], performs, follows)
        case ComposedBitemporalOpening():
            _inserted(order, write.insert.instruction.rows[0], performs, follows)
            for segment in write.transform.segments:
                _changed(order, segment.assigned, segment.replaces, performs, follows)
        case ComposedTemporalWrite():
            for segment in write.transform.segments:
                _changed(order, segment.assigned, segment.replaces, performs, follows)
        case _:
            instruction = write.instruction
            mutation = instruction.mutation
            _changed(
                order,
                instruction.rows[0] if mutation in ASSIGNMENT_MUTATIONS else None,
                mutation in REPLACE_MUTATIONS,
                performs,
                follows,
            )


def _states(row: ManagedRow, member: MemberIdentity) -> bool:
    """Whether ``row`` states a value for ``member``."""
    position = row.selection.members.index.get(member)
    return position is not None and row.stated(position)


def _value(row: ManagedRow, member: MemberIdentity) -> object:
    """The value ``row`` gives ``member``: null where it states none, as a
    replacement leaves an unstated member."""
    position = row.selection.members.index.get(member)
    return None if position is None or not row.stated(position) else row.at(position)


def _inserted(
    order: _EntityOrder,
    row: ManagedRow,
    performs: dict[WriteAction, None],
    follows: dict[WriteAction, None],
) -> None:
    """An insertion of ``row``: it inserts a row of its family, follows the
    insertion of each row it references, and takes the value of each unique
    key it gives no null member."""
    if order.inserted is not None:
        performs[order.inserted] = None
    for reference in order.references:
        if _value(row, reference.member) is not None:
            follows[reference.inserted] = None
    for key in order.unique:
        if all(_value(row, member) is not None for member in key.members):
            follows[key.released] = None


def _changed(
    order: _EntityOrder,
    assigned: ManagedRow | None,
    replaces: bool,
    performs: dict[WriteAction, None],
    follows: dict[WriteAction, None],
) -> None:
    """A write of existing state: a destruction where nothing is
    ``assigned``, otherwise an assignment of the members ``assigned`` states,
    or of every member where it ``replaces``.

    A destruction removes every reference its Entity declares and releases
    every unique value, and deleting a row of a Non-Temporal family follows
    every removal of a reference to that family. An assignment removes each
    reference it assigns, follows the insertion of each row it gives one a
    value, releases each unique key it assigns a member of, and takes the
    key's value where it assigns no member of it null.
    """
    if assigned is None:
        for action in order.removes:
            performs[action] = None
        if order.deletion_follows is not None:
            follows[order.deletion_follows] = None
        return
    for reference in order.references:
        member = reference.member
        if replaces or _states(assigned, member):
            performs[reference.removed] = None
            if _value(assigned, member) is not None:
                follows[reference.inserted] = None
    for key in order.unique:
        stated = [member for member in key.members if replaces or _states(assigned, member)]
        if stated:
            performs[key.released] = None
            if all(_value(assigned, member) is not None for member in stated):
                follows[key.released] = None


class WritePositions:
    """What each buffer slot performs and follows, kept current as slots are
    appended, replaced, and vacated, and the latest slot doing each action.

    The latest is found in logarithmic time: each action keeps a heap of the
    slots that took it on, from which a slot that no longer does is dropped
    only when it surfaces.
    """

    __slots__ = ("_actions", "_followers", "_performers")

    def __init__(self) -> None:
        self._actions: list[WriteActions] = []
        self._performers: dict[WriteAction, list[int]] = {}
        self._followers: dict[WriteAction, list[int]] = {}

    def at(self, position: int) -> WriteActions:
        """What the slot at ``position`` performs and follows."""
        return self._actions[position]

    def append(self, actions: WriteActions) -> None:
        """Record a slot appended after every other, doing ``actions``."""
        position = len(self._actions)
        self._actions.append(actions)
        _push(self._performers, actions.performs, (), position)
        _push(self._followers, actions.follows, (), position)

    def replace(self, position: int, actions: WriteActions) -> None:
        """Record that the slot at ``position`` now does ``actions``."""
        held = self._actions[position]
        self._actions[position] = actions
        _push(self._performers, actions.performs, held.performs, position)
        _push(self._followers, actions.follows, held.follows, position)

    def vacate(self, position: int) -> None:
        """Record that the slot at ``position`` holds no write."""
        self._actions[position] = NO_ACTIONS

    def last_performer(self, actions: Iterable[WriteAction]) -> int:
        """The latest position performing any of ``actions``, or -1."""
        return _latest(self._performers, actions, self._actions, _PERFORMS)

    def last_follower(self, actions: Iterable[WriteAction]) -> int:
        """The latest position following any of ``actions``, or -1."""
        return _latest(self._followers, actions, self._actions, _FOLLOWS)


def _push(
    index: dict[WriteAction, list[int]],
    actions: tuple[WriteAction, ...],
    held: tuple[WriteAction, ...],
    position: int,
) -> None:
    """Enter ``position`` in the heap of each of ``actions`` it did not
    already do as one of ``held``; heaps hold negated positions, so the
    latest is first."""
    for action in actions:
        if action not in held:
            heappush(index.setdefault(action, []), -position)


_PERFORMS: Final[Callable[[WriteActions], tuple[WriteAction, ...]]] = attrgetter("performs")
_FOLLOWS: Final[Callable[[WriteActions], tuple[WriteAction, ...]]] = attrgetter("follows")


def _latest(
    index: dict[WriteAction, list[int]],
    actions: Iterable[WriteAction],
    slots: Sequence[WriteActions],
    side: Callable[[WriteActions], tuple[WriteAction, ...]],
) -> int:
    """The latest of the slots doing any of ``actions`` on ``side``, or -1,
    dropping each slot that surfaces in ``index`` no longer doing it."""
    latest = -1
    for action in actions:
        heap = index.get(action)
        if heap is None:
            continue
        while heap and action not in side(slots[-heap[0]]):
            heappop(heap)
        if heap and -heap[0] > latest:
            latest = -heap[0]
    return latest


@dataclass(frozen=True, slots=True)
class WriteBatch:
    """Writes of one Entity and :data:`kind` that run together, in authored
    order, writing each object, by its family's key, at most once."""

    target: EntityIdentity
    kind: WriteKind
    writes: list[ComposedWrite]


@dataclass(frozen=True, slots=True)
class FlushStage:
    """Consecutive batches of one flush that write each object at most once,
    so they settle together once every earlier stage completed."""

    batches: tuple[WriteBatch, ...]


def place_writes(
    writes: Sequence[ComposedWrite],
    rules: WriteOrderRules,
    families: inheritance.InheritanceFacet,
) -> tuple[FlushStage, ...]:
    """``writes``, in authored order, placed in batches and cut into stages
    (`m-unit-work` *Authored write order*).

    A write joins the earliest batch of its Entity and kind that runs no
    earlier than the last batch performing an action it follows or writing its
    object, and does not already write its object; with none, it opens a batch
    at the end. Once that floor reaches the object's own last batch, that batch
    is the only one at or after it that can hold the object. A stage ends
    before the batch that would write an object again.
    """
    batches: list[WriteBatch] = []
    objects: list[set[FamilyKey]] = []
    of_kind: dict[tuple[EntityIdentity, WriteKind], list[int]] = {}
    last_of_object: dict[FamilyKey, int] = {}
    performed: dict[WriteAction, int] = {}
    for write in writes:
        key = family_key(write.object_key, families)
        actions = rules.actions(write)
        own = last_of_object.get(key, -1)
        floor = own
        for action in actions.follows:
            performer = performed.get(action, -1)
            if performer > floor:
                floor = performer
        target = write.target.identity
        kind = write.kind
        candidates = of_kind.get((target, kind))
        if candidates is None:
            candidates = of_kind[target, kind] = []
        found = bisect_left(candidates, floor)
        if found < len(candidates) and candidates[found] == own:
            found += 1
        if found < len(candidates):
            position = candidates[found]
            batches[position].writes.append(write)
            objects[position].add(key)
        else:
            position = len(batches)
            batches.append(WriteBatch(target, kind, [write]))
            objects.append({key})
            candidates.append(position)
        last_of_object[key] = position
        for action in actions.performs:
            if performed.get(action, -1) < position:
                performed[action] = position
    return _staged(batches, objects)


def _staged(
    batches: Sequence[WriteBatch], objects: Sequence[set[FamilyKey]]
) -> tuple[FlushStage, ...]:
    """``batches`` cut into stages, each ending before the batch that writes
    an object again, by the objects each batch writes."""
    stages: list[FlushStage] = []
    held: list[WriteBatch] = []
    staged: set[FamilyKey] = set()
    for batch, written in zip(batches, objects, strict=True):
        if held and not staged.isdisjoint(written):
            stages.append(FlushStage(tuple(held)))
            held = []
            staged = set()
        held.append(batch)
        staged |= written
    if held:
        stages.append(FlushStage(tuple(held)))
    return tuple(stages)
