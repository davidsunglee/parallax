from __future__ import annotations

import datetime as dt
from collections.abc import Iterator, Sequence
from dataclasses import replace
from enum import Enum
from typing import Literal, Protocol

from parallax.core._execution._unit_work._errors import (
    WRITE_EVIDENCE_ALREADY_CLAIMED,
    WRITE_EVIDENCE_INSERTED,
    write_evidence_refusal,
)
from parallax.core._execution._unit_work._write_ownership import (
    InsertionComposition,
    KeyedWriteRefusalAdvice,
)
from parallax.core._execution._unit_work.claims import (
    ClaimOutcome,
    ClaimScope,
    WriteIntent,
    admits,
    admits_composed,
    claimed_object,
    keyed_intent,
)
from parallax.core._execution._unit_work.evidence import InsertionIdentity, RetainedObservation
from parallax.core._execution._unit_work.instructions import (
    DESTRUCTIVE_MUTATIONS,
    REPLACE_MUTATIONS,
)
from parallax.core._execution._unit_work.keys import FamilyKey, family_key
from parallax.core._execution._unit_work.preparation import (
    PreparedKeyedInstruction,
    derive_keyed_instruction,
)
from parallax.core._execution._unit_work.source_registry import SourceRegistry
from parallax.core._execution._unit_work.write_items import (
    AdmittedWrite,
    CallerConditioned,
    ComposedBitemporalOpening,
    ComposedTemporalWrite,
    ComposedWrite,
    InsertionAuthorized,
    KeyedInsert,
    LicensedWrite,
    SourceBacked,
    StateObserved,
    TemporalCoverageAuthority,
    TemporalCoverageWrite,
    TemporalIntent,
    TxStartConditioned,
    UnversionedLocked,
    VersionConditioned,
    WriteAuthority,
    compact_observed_run,
    compose_temporal_write,
    distinct_evidence,
    is_licensed_by,
    temporal_intent,
)
from parallax.core._execution._unit_work.write_order import (
    NO_ACTIONS,
    WriteOrderRules,
    WritePositions,
)
from parallax.core.internal import inheritance, temporal_read
from parallax.core.internal.base import UsageError
from parallax.core.internal.metamodel import CompiledEntity, Metamodel
from parallax.core.internal.planned_step.keys import ObjectKey, ObjectStateKey
from parallax.core.internal.planned_step.managed_row import ManagedRow
from parallax.core.internal.planned_step.observe import PredecessorRow, TemporalObservation
from parallax.core.internal.temporal_read import TimeInterval, milestone_edge, valid_time_coverage
from parallax.core.internal.temporal_write.coverage import NO_TRANSFORM

__all__ = [
    "BufferOutcome",
    "HoldStatedRevision",
    "WriteAdmission",
]


class BufferOutcome(Enum):
    """What buffering one accepted item did to the buffer's pending inserts.

    Both values mean the item was buffered; a refused item raises instead.
    ``CANCELLED_PENDING_INSERT`` reports a destructive keyed write that
    cancelled a still-unflushed insert of its object — the pair the flush
    emits nothing for — and nothing about SQL.
    """

    BUFFERED = "buffered"
    CANCELLED_PENDING_INSERT = "cancelled-pending-insert"


type _LiveItem = AdmittedWrite | ComposedTemporalWrite | ComposedBitemporalOpening

type _PendingItem = _LiveItem | None

type _Claimed = LicensedWrite[WriteAuthority]

type _Place = Literal["first", "second", "both"]
"""Where a write of an object that combines with the object's latest pending
write goes (`m-unit-work` *Authored write order*): the combination at the
latest write's place, the combination at the arriving write's own place, or
both writes apart, each at its own place."""


class _ObjectSlots:
    """The ascending positions of each object's live slots, by its family's
    key: one position until the object's second slot, a list from then on.

    While one object has slots, they stay in the two lone fields; a second
    object's first slot moves both objects into the map, which holds every
    object for as long as it holds any: most buffers write one object, and a
    map entry retains far more than two fields."""

    __slots__ = ("_by_object", "_lone", "_lone_slots")

    def __init__(self) -> None:
        self._lone: FamilyKey | None = None
        self._lone_slots: int | list[int] = 0
        self._by_object: dict[FamilyKey, int | list[int]] = {}

    def positions(self, family: FamilyKey) -> Sequence[int]:
        held = self._held(family)
        if held is None:
            return ()
        return (held,) if isinstance(held, int) else held

    def latest(self, family: FamilyKey) -> int:
        """The latest position of the object ``family`` names, which has one."""
        held = self._held(family)
        assert held is not None  # the object has a live slot
        return held if isinstance(held, int) else held[-1]

    def add(self, family: FamilyKey, position: int) -> None:
        """Record ``position``, after every position recorded, for the object
        ``family`` names."""
        lone = self._lone
        if lone is None and not self._by_object:
            self._lone = family
            self._lone_slots = position
        elif family == lone:
            self._lone_slots = _with(self._lone_slots, position)
        else:
            by_object = self._by_object
            if lone is not None:
                by_object[lone] = self._lone_slots
                self._release_lone()
            held = by_object.get(family)
            by_object[family] = position if held is None else _with(held, position)

    def remove(self, family: FamilyKey, position: int) -> None:
        """Forget ``position``, a recorded position of the object ``family``
        names."""
        if family == self._lone:
            if not _remains_after(self._lone_slots, position):
                self._release_lone()
        elif not _remains_after(self._by_object[family], position):
            del self._by_object[family]

    def clear(self) -> None:
        self._release_lone()
        self._by_object.clear()

    def _release_lone(self) -> None:
        self._lone = None
        self._lone_slots = 0

    def _held(self, family: FamilyKey) -> int | list[int] | None:
        if family == self._lone:
            return self._lone_slots
        return self._by_object.get(family)


def _with(held: int | list[int], position: int) -> int | list[int]:
    if isinstance(held, int):
        return [held, position]
    held.append(position)
    return held


def _remains_after(held: int | list[int], position: int) -> bool:
    """Whether ``held`` keeps a position once ``position`` leaves it."""
    if isinstance(held, int):
        assert held == position  # the index holds every live slot
        return False
    held.remove(position)
    return bool(held)


class HoldStatedRevision(Protocol):
    """Hold the revision a target write's caller stated, answering the write
    as holding it left it — with any row it read that the write keeps — or
    refuse the write with its condition's refusal."""

    def __call__[A: CallerConditioned](self, item: LicensedWrite[A], /) -> LicensedWrite[A]: ...


class WriteAdmission:
    """One unit of work's accepted writes: the buffer composed as each
    write is admitted, and where each object's pending writes stand in it
    (`m-unit-work` "Observed-State Coalescing").

    :meth:`admit` accepts a write a source licensed, :meth:`admit_target` a
    write a caller conditioned, and :meth:`admit_insert` an insert, or each
    refuses it, with nothing pending changed. The lifecycle of each
    insertion — whether it still stands, what it left stored, and when it
    retires — is ``registry``'s, which this asks through its named
    transitions. Composition follows authored order:

    * an amendment or replacement its insertion authorized of an object whose
      insert is still pending folds into that insert where the two combine,
      and otherwise stands apart after it, as a write of what the insert
      opens; a destructive write of a Non-Temporal or Transaction-Time-Only
      object cancels the pair and every write the insertion authorized beside
      it, unless a write authored since follows the insert, when every one of
      them stays and the destruction joins the latest. A Bitemporal opening
      composes the edits combining with it over its coverage, an edit standing
      apart reaching only as far as the opening and the replacements its
      insertion authorized do, and a write
      a read authorized changes the coverage that read observed beside it
      (:class:`~parallax.core._execution._unit_work.write_items.ComposedBitemporalOpening`),
      while one beside any other pending insert of its family's key is refused;
    * writes claiming one non-temporal scope coalesce by the claim algebra
      (:func:`~parallax.core._execution._unit_work.claims.admits`), a
      target write keeping its condition through every overwrite and
      destruction;
    * a temporal object's writes against its existing coverage — observed ones,
      those an admitted insertion authorized, and target writes
      alike — compose, once a second arrives, into one
      :class:`~parallax.core._execution._unit_work.write_items.ComposedTemporalWrite`,
      whose transform keeps only surviving values while every write's
      condition stays. An initial run of writes of one observed state over one
      window keeps one intent, as a non-temporal pair coalesces. Writes of the
      object over disjoint windows stay separate operations inside it, each
      with its own condition.

    A write joins only its object's latest pending write, and is judged
    against every pending write of the object. The combination takes the
    latest write's place where the arriving write need follow nothing
    authored since, else the arriving write's own place where nothing
    authored since had to follow the latest write; otherwise the two stay
    apart, and the later starts from what the earlier leaves.

    Planning borrows :meth:`composed_writes` without changing it; only a
    successfully planned buffer is drained (:meth:`drain_planned`).
    """

    __slots__ = (
        "_families",
        "_order",
        "_pending_by_object",
        "_positions",
        "_registry",
        "_temporal_facet",
        "_writes",
    )

    def __init__(
        self, meta: Metamodel, *, registry: SourceRegistry, order: WriteOrderRules
    ) -> None:
        self._families = inheritance.inheritance_facet_of(meta)
        self._temporal_facet = temporal_read.temporal_facet_of(meta)
        self._registry = registry
        self._writes: list[_PendingItem] = []
        # Every question about an object's pending writes — its insertions,
        # its claims at their scopes, its temporal composition, its whole
        # removal — is answered from its slots, matching each slot's concrete
        # identity where the question needs it.
        self._pending_by_object = _ObjectSlots()
        # What each slot performs and follows, and where, built by the first
        # write of an object that a write authored since separates from the
        # object's latest one, and kept current from then on: most buffers
        # never build it. Object identity is the index above's.
        self._order = order
        self._positions: WritePositions | None = None

    def __bool__(self) -> bool:
        """Whether the buffer has anything for a flush to process —
        composed writes, or writes composition left nothing of."""
        return bool(self._writes)

    def admit(self, item: LicensedWrite[SourceBacked]) -> BufferOutcome:
        """Accept ``item``, a write of existing state a source licensed, into
        the buffer, composing it there — all of it, or nothing.

        A write an insertion authorized is admitted only while that authority
        stands. A write a read authorized is refused
        (``write-evidence-already-claimed``) beside a pending Non-Temporal or
        Transaction-Time-Only insertion of its family's key, as is an arriving
        keyed intent a held claim cannot absorb. The outcome reports whether
        ``item``, a destructive write leaving nothing of its object's
        still-pending insert and reaching no stored coverage past it,
        cancelled that pair, which no write authored since follows.
        """
        family = family_key(item.object_key, self._families)
        if is_licensed_by(item, InsertionAuthorized):
            item = self._resolve_insertion(item, family)
        elif self._is_beside_pending_insertion(item, family):
            raise _beside_pending_insertion(item.object_key)
        if (
            is_licensed_by(item, StateObserved) or is_licensed_by(item, InsertionAuthorized)
        ) and self._is_temporal(item.target):
            return self._admit_temporal(item, family)
        outcome = self._check_keyed_claim(item, family)
        folded = self._folded(item, family)
        if folded is not None:
            return folded
        # Only a write folding into its object's pending insert claims nothing.
        assert outcome is not None
        self._combine_claimed(item, family, outcome)
        return BufferOutcome.BUFFERED

    def admit_target(
        self,
        item: LicensedWrite[CallerConditioned],
        *,
        hold_stated_revision: HoldStatedRevision | None,
    ) -> None:
        """Accept ``item``, a write a caller conditioned, into the buffer,
        composing it there — all of it, or nothing.

        It is refused where this attempt inserted its object
        (``write-evidence-inserted``) or it cannot join the object's pending
        writes (``write-evidence-already-claimed``). Only then, unless a
        pending write of the same state already proves the state it starts
        from, ``hold_stated_revision`` holds the caller's revision, or refuses
        it; with none, nothing is read and the condition stays the write's.
        """
        if is_licensed_by(item, TxStartConditioned):
            self._admit_temporal_target(item, hold_stated_revision)
            return
        assert is_licensed_by(item, VersionConditioned)  # a caller states one of the two
        self._admit_versioned_target(item, hold_stated_revision)

    def admit_insert(
        self, insert: KeyedInsert, *, insertion_advice: KeyedWriteRefusalAdvice | None
    ) -> InsertionIdentity:
        """Accept ``insert`` into the buffer, answering the identity of the
        insertion it opens — or refuse a repeat of an insertion still standing,
        with nothing pending changed
        (:meth:`~parallax.core._execution._unit_work.source_registry.SourceRegistry.open_insertion`).

        ``insertion_advice`` is kept for a repeat of this insertion.
        """
        key = insert.object_key
        family = family_key(key, self._families)
        target = insert.target
        held = self._composition(family, key) if self._is_temporal(target) else None
        identity = self._registry.open_insertion(
            insert,
            pending_composition=None if held is None else held.transform,
            removes_object=not self._is_bitemporal(target) and self._removes_whole(family, key),
            insertion_advice=insertion_advice,
        )
        self._append(insert, family)
        return identity

    def _slots(self, family: FamilyKey) -> Iterator[tuple[int, _LiveItem]]:
        """Each live slot of the object ``family`` names, with its position,
        in authored order."""
        writes = self._writes
        for position in self._pending_by_object.positions(family):
            write = writes[position]
            assert write is not None  # the index holds only live slots
            yield position, write

    def _append(self, item: _LiveItem, family: FamilyKey) -> None:
        """Buffer ``item``, a write of the object ``family`` names, after
        every write pending."""
        writes = self._writes
        position = len(writes)
        writes.append(item)
        self._pending_by_object.add(family, position)
        positions = self._positions
        if positions is not None:
            positions.append(self._order.actions(item))

    def _replace(self, position: int, item: _LiveItem) -> None:
        """Rewrite the slot at ``position`` as ``item``, a combination of the
        write there with a later one of its object."""
        self._writes[position] = item
        positions = self._positions
        if positions is not None:
            positions.replace(position, self._order.actions(item))

    def _vacate(self, family: FamilyKey, position: int) -> None:
        """Empty the slot at ``position``, a write of the object ``family``
        names that composition moved or cancelled."""
        self._writes[position] = None
        positions = self._positions
        if positions is not None:
            positions.vacate(position)
        self._pending_by_object.remove(family, position)

    def _latest(self, family: FamilyKey) -> int:
        """The position of the latest live slot of the object ``family``
        names, which has one."""
        return self._pending_by_object.latest(family)

    def _placement(self, position: int, arriving: AdmittedWrite) -> _Place:
        """Where ``arriving`` and its object's latest pending write, at
        ``position``, go once combined: at ``position`` where ``arriving`` need
        follow no write authored since, at ``arriving``'s own place where no
        write authored since had to follow the one at ``position``, or apart."""
        if self._last_live() == position:
            return "first"
        positions = self._built_positions()
        if positions.last_performer(self._order.actions(arriving).follows) <= position:
            return "first"
        if positions.last_follower(positions.at(position).performs) <= position:
            return "second"
        return "both"

    def _last_live(self) -> int:
        """The position of the latest live slot, which the buffer has."""
        writes = self._writes
        last = len(writes) - 1
        while writes[last] is None:
            last -= 1
        return last

    def _built_positions(self) -> WritePositions:
        """What each slot performs and follows, built on first use."""
        positions = self._positions
        if positions is None:
            positions = self._positions = WritePositions()
            for write in self._writes:
                positions.append(NO_ACTIONS if write is None else self._order.actions(write))
        return positions

    def _is_followed(self, position: int) -> bool:
        """Whether a write authored since the pending insert at ``position``
        follows it for a reason other than writing its object."""
        insert = self._writes[position]
        assert insert is not None  # a pending insert is live
        performs = self._order.actions(insert).performs
        if not performs or self._last_live() == position:
            return False
        return self._built_positions().last_follower(performs) > position

    def _combine_at(
        self,
        family: FamilyKey,
        position: int,
        arriving: AdmittedWrite,
        combined: _LiveItem,
        apart: _LiveItem | None = None,
    ) -> None:
        """Combine ``arriving`` with its object's latest pending write at
        ``position`` as ``combined``, at the place :meth:`_placement`
        decides, or buffer ``apart`` — ``arriving`` itself unless given — after
        it."""
        match self._placement(position, arriving):
            case "first":
                self._replace(position, combined)
            case "second":
                self._vacate(family, position)
                self._append(combined, family)
            case "both":
                self._append(arriving if apart is None else apart, family)

    def _pending_insert(self, family: FamilyKey, key: ObjectKey) -> int | None:
        """The position of ``key``'s latest pending insert, a composition its
        insertion ended included, if any."""
        latest = None
        for position, write in self._slots(family):
            if (
                isinstance(write, KeyedInsert | ComposedBitemporalOpening)
                and write.object_key == key
            ):
                latest = position
        return latest

    def _has_pending_insert(self, family: FamilyKey) -> bool:
        """Whether an insert of the object ``family`` names is pending, of any
        concrete Entity of that family."""
        return any(
            isinstance(write, KeyedInsert | ComposedBitemporalOpening)
            for _, write in self._slots(family)
        )

    def _removes_whole(self, family: FamilyKey, key: ObjectKey) -> bool:
        """Whether a pending write destroys Non-Temporal or
        Transaction-Time-Only object ``key``, which removes all of it."""
        return any(_destroys(write, key) for _, write in self._slots(family))

    def _admit_temporal(
        self, item: LicensedWrite[StateObserved | InsertionAuthorized], family: FamilyKey
    ) -> BufferOutcome:
        """Admit a keyed write of a temporal object, refused where it cannot
        compose with that object's pending writes, judged over every one of
        them. A write folding into its object's still-pending insert is judged
        against the object's other compositions too."""
        key = item.object_key
        instruction = item.instruction
        arriving = temporal_intent(instruction, item.authority)
        if not self._admits_temporal(item.target, family, key, arriving):
            raise _already_claimed(key)
        folded = self._folded(item, family)
        if folded is not None:
            return folded
        self._add_temporal(self._within_opening(item, family), arriving, family)
        return BufferOutcome.BUFFERED

    def _within_opening(
        self, item: LicensedWrite[StateObserved | InsertionAuthorized], family: FamilyKey
    ) -> LicensedWrite[StateObserved | InsertionAuthorized]:
        """``item``, over the window it writes: an edit of a still-pending
        Bitemporal opening that stands apart from it reaches only as far as
        the opening and the replacements its insertion authorized do, those
        standing apart included, though it still claims the window it
        states."""
        if not is_licensed_by(item, InsertionAuthorized) or not self._is_bitemporal(item.target):
            return item
        position = self._pending_insert(family, item.object_key)
        if position is None:
            return item
        instruction = item.instruction
        apart = self._replacements_after(family, item.object_key, position)
        window = _as_opening(self._writes[position]).reach(instruction, apart)
        if window == instruction.valid_time_window:
            return item
        return replace(
            item,
            instruction=derive_keyed_instruction(
                instruction, instruction.rows, valid_time_window=window
            ),
        )

    def _replacements_after(
        self, family: FamilyKey, key: ObjectKey, position: int
    ) -> Iterator[TimeInterval]:
        """The window of each replacement of object ``key``, whose
        still-pending Bitemporal opening is at ``position``, that its insertion
        authorized and that stands apart after it, alone or composed with
        writes a read authorized."""
        for slot, write in self._slots(family):
            if (
                slot > position
                and isinstance(write, LicensedWrite | ComposedTemporalWrite)
                and write.object_key == key
            ):
                for intent in _coverage_write(write).intents:
                    window = intent.write_intent.valid_time_window
                    if intent.replaces and is_licensed_by(intent, InsertionAuthorized):
                        assert window is not None  # a Bitemporal write states its window
                        yield window

    def _folded(self, item: LicensedWrite[SourceBacked], family: FamilyKey) -> BufferOutcome | None:
        """What folding ``item`` into its object's still-pending insert did, or
        ``None`` where it writes existing state instead: an insert takes only
        a write its own insertion authorized, and a write a read authorized
        beside a pending Non-Temporal or Transaction-Time-Only insert was
        already refused.

        An object's indexed insert is still pending unless composition ended
        it as a Bitemporal opening, and only a write that opening's insertion
        authorized could fold there: that authority ended with it, so such a
        write was already refused. A write joins the insert only while it is
        the object's latest pending write: once a write of the insertion's
        stands apart after it, a later one joins that write instead, except
        that a destruction of a Non-Temporal or Transaction-Time-Only object
        still cancels the insert and every write beside it, unless a write
        authored since follows the insert; it then joins its object's latest
        pending write as a write of the row the insert opens.
        """
        if not is_licensed_by(item, InsertionAuthorized):
            return None
        position = self._pending_insert(family, item.object_key)
        if position is None:
            return None
        bitemporal = self._is_bitemporal(item.target)
        destroys = item.instruction.mutation in DESTRUCTIVE_MUTATIONS
        if position != self._latest(family) and (bitemporal or not destroys):
            return None
        if not bitemporal:
            return self._fold_into_pending_insert(item, family, position)
        return self._fold_bitemporal_opening(item, family, position)

    def _is_beside_pending_insertion(
        self, item: LicensedWrite[SourceBacked], family: FamilyKey
    ) -> bool:
        """Whether ``item``, a write a read authorized, addresses a
        Non-Temporal or Transaction-Time-Only object whose family's key has an
        insertion pending, of any concrete Entity of that family."""
        return self._has_pending_insert(family) and not self._is_bitemporal(item.target)

    def composed_writes(self) -> tuple[ComposedWrite, ...]:
        """The buffer's composed writes, in authored order, with every
        cancelled write gone; an edit its insertion authorized appears in its
        pending insert or opening where the two combined, and after it where
        it stands apart."""
        return tuple(item for item in self._writes if item is not None)

    def drain_planned(self) -> None:
        """End the buffer its flush planned.

        An insertion the buffer held is stored from then on, unless a later
        write of the buffer removes it, and a removal of everything an earlier
        insertion of an object opened retires that insertion's authority.
        """
        pending_keys: dict[ObjectKey, None] = {}
        removed_objects: dict[ObjectKey, None] = {}
        for write in self._writes:
            if isinstance(write, KeyedInsert | ComposedBitemporalOpening):
                pending_keys[write.object_key] = None
            elif (
                write is not None
                and _destroys(write, write.object_key)
                and not self._is_bitemporal(write.target)
            ):
                removed_objects[write.object_key] = None
        if pending_keys or removed_objects:
            self._registry.finish_insertion_planning(
                pending_keys=pending_keys, removed_objects=removed_objects
            )
        self._clear_buffer()

    def discard(self) -> None:
        """Drop the buffer and its claims."""
        self._clear_buffer()

    def _admit_temporal_target(
        self,
        item: LicensedWrite[TxStartConditioned],
        hold_stated_revision: HoldStatedRevision | None,
    ) -> None:
        instruction = item.instruction
        key = item.object_key
        family = family_key(key, self._families)
        arriving = TemporalIntent(
            self._target_intent(item),
            item.authority,
            replaces=instruction.mutation in REPLACE_MUTATIONS,
        )
        if not self._admits_temporal(item.target, family, key, arriving):
            raise _already_claimed(key)
        if hold_stated_revision is not None and not self._states_window(
            family, key, instruction.valid_time_window
        ):
            held = hold_stated_revision(item)
            if held.authority is not item.authority:
                arriving = replace(arriving, authority=held.authority)
            item = held
        self._add_temporal(item, arriving, family)

    def _admit_versioned_target(
        self,
        item: LicensedWrite[VersionConditioned],
        hold_stated_revision: HoldStatedRevision | None,
    ) -> None:
        intent = self._target_intent(item)
        scope = item.claim_scope
        assert scope is not None  # a caller's stated version names the state it claims
        key = item.object_key
        family = family_key(key, self._families)
        held = self._claimed_at(family, scope)
        outcome = admits(self._intent_at(held), intent)
        if self._claims_another_scope(family, key, scope) or outcome == "incompatible":
            raise _already_claimed(key)
        if hold_stated_revision is not None and held is None:
            item = hold_stated_revision(item)
        self._combine_claimed(item, family, outcome)

    def _target_intent(self, item: LicensedWrite[CallerConditioned]) -> WriteIntent:
        """What ``item``, a write a caller conditioned, intends — refused where
        this attempt inserted its object."""
        key = item.object_key
        if self._registry.has_admitted_insertion(key):
            raise write_evidence_refusal(
                WRITE_EVIDENCE_INSERTED,
                key,
                "this transaction inserted the object this write addresses, so no caller's "
                "revision describes it; until the transaction commits, write it through the "
                "value the insert took or a read of it",
            )
        intent = keyed_intent(item.instruction)
        assert intent is not None  # a target write is no insert
        return intent

    def _resolve_insertion(
        self, item: LicensedWrite[InsertionAuthorized], family: FamilyKey
    ) -> LicensedWrite[InsertionAuthorized]:
        """``item`` checked against the authority it carries, given the claim
        scope its stored Non-Temporal row takes, and checked against the
        still-pending opening it folds into — or refused.

        The registry is asked again here, after preparation, because
        preparation runs caller-owned code that can retire or supersede the
        insertion. A Non-Temporal write beside a write of the insertion's that
        stands apart from its still-pending insert claims that write's scope.
        """
        item = self._registry.resolve_insertion_authorized_write(item)
        key = item.object_key
        position = self._pending_insert(family, key)
        if position is None:
            return item
        if not self._opening_admits(position, item.instruction):
            raise _already_claimed(key)
        if item.claim_scope is None and not self._is_temporal(item.target):
            latest = self._writes[self._latest(family)]
            if isinstance(latest, LicensedWrite) and latest.object_key == key:
                item = self._registry.apart_from_opening(item)
        return item

    def _check_keyed_claim(
        self, item: LicensedWrite[SourceBacked], family: FamilyKey
    ) -> ClaimOutcome | None:
        """What a non-temporal write becomes against the claim held at its
        scope, or ``None`` where it claims nothing — refused where it cannot
        join that claim or its object's pending caller-conditioned write."""
        scope = item.claim_scope
        if scope is None:
            return None
        intent = keyed_intent(item.instruction)
        assert intent is not None  # a claimed write is no insert
        claimed = claimed_object(scope)
        conditioned = self._conditioned_scope(family, claimed)
        outcome = admits(self._intent_at(self._claimed_at(family, scope)), intent)
        if conditioned in (None, scope) and outcome != "incompatible":
            return outcome
        raise write_evidence_refusal(
            WRITE_EVIDENCE_ALREADY_CLAIMED,
            claimed,
            "a write already buffered in this transaction claims what this one settles "
            "against, for an intent it cannot be combined with — a different Valid-Time region "
            "composes no interval, and an assignment after a destructive intent resurrects "
            "nothing; read the row through this transaction to flush the buffered intent and "
            "settle against fresh state",
        )

    def _claimed_at(self, family: FamilyKey, scope: ClaimScope) -> int | None:
        """The position of the latest Non-Temporal write that claims ``scope``,
        if any: a scope names one concrete object, so no other object's write
        matches it."""
        claimed = None
        for position, write in self._slots(family):
            if isinstance(write, LicensedWrite) and write.claim_scope == scope:
                claimed = position
        return claimed

    def _intent_at(self, position: int | None) -> WriteIntent | None:
        """What the claim held by the write at ``position`` intends, or
        ``None`` where no write claims the scope."""
        if position is None:
            return None
        write = self._writes[position]
        assert isinstance(write, LicensedWrite)  # only a licensed write claims
        return keyed_intent(write.instruction)

    def _claims_another_scope(self, family: FamilyKey, key: ObjectKey, scope: ClaimScope) -> bool:
        """Whether a pending write claims Non-Temporal object ``key`` at a
        scope other than ``scope``."""
        for _, write in self._slots(family):
            if isinstance(write, LicensedWrite):
                held = write.claim_scope
                if held is not None and held != scope and claimed_object(held) == key:
                    return True
        return False

    def _conditioned_scope(self, family: FamilyKey, key: ObjectKey) -> ClaimScope | None:
        """The scope of Non-Temporal object ``key``'s pending write a caller's
        stated version conditioned, if any; admission keeps at most one."""
        for _, write in self._slots(family):
            if is_licensed_by(write, VersionConditioned) and write.object_key == key:
                return write.claim_scope
        return None

    def _opening_admits(self, position: int, instruction: PreparedKeyedInstruction) -> bool:
        """Whether ``instruction`` composes with the still-pending opening at
        ``position``: an assignment never reaches coverage an earlier write of
        the opening destroyed, and a destruction overlapping an earlier write
        states exactly its window
        (:func:`~parallax.core._execution._unit_work.claims.admits_composed`)."""
        held = self._writes[position]
        if not isinstance(held, ComposedBitemporalOpening):
            return True
        intent = keyed_intent(instruction)
        assert intent is not None  # an opening's own writes are no inserts
        return (
            admits_composed(((None, held_intent) for held_intent in held.intents), None, intent)
            != "incompatible"
        )

    def _fold_bitemporal_opening(
        self, write: LicensedWrite[InsertionAuthorized], family: FamilyKey, position: int
    ) -> BufferOutcome | None:
        """Compose a write its insertion authorized over the coverage that
        insertion's still-pending Bitemporal opening at ``position`` opens, or
        answer ``None`` where a write authored since keeps the two from
        combining, so the write stands apart after the opening
        (:meth:`_within_opening`).

        The opening ends once nothing its writes opened survives. It is then
        cancelled, unless a composed replacement reached stored coverage past
        it: the composed destruction still settles there, though the insert no
        longer stands, so a further insert of the object follows it.
        """
        place = self._placement(position, write)
        if place == "both":
            return None
        base = _as_opening(self._writes[position])
        instruction = write.instruction
        opening = base.followed_by(instruction, self._key_name(instruction.target))
        composition = self._registry.apply_insertion_composition(
            write.object_key, arriving=write, proposed_opening=opening
        )
        if composition is InsertionComposition.CANCELLED:
            return self._cancel_opening(family, position)
        if place == "first":
            self._replace(position, opening)
        else:
            self._vacate(family, position)
            self._append(opening, family)
        return BufferOutcome.BUFFERED

    def _fold_into_pending_insert(
        self, item: LicensedWrite[InsertionAuthorized], family: FamilyKey, position: int
    ) -> BufferOutcome | None:
        """Fold a write its insertion authorized into that insertion's
        still-pending Non-Temporal or Transaction-Time-Only insert at
        ``position``, which takes an amendment's values and is cancelled by
        any destruction, which removes all of it, unless a write authored
        since follows the insert. An amendment that a write authored since
        keeps from combining with the insert, or a destruction of an insert
        that one follows, stands apart after it, claiming the row the insert
        stores; ``None`` where the destruction joins the write of that row
        standing apart already, by the claim both hold."""
        composition = self._registry.apply_insertion_composition(
            item.object_key, arriving=item, proposed_opening=None
        )
        if composition is InsertionComposition.CANCELLED:
            if not self._is_followed(position):
                return self._cancel_opening(family, position)
            # Only a Non-Temporal insert does anything a write follows.
            assert not self._is_temporal(item.target)
            if item.claim_scope is not None:
                return None
            self._append(self._registry.apart_from_opening(item), family)
            return BufferOutcome.BUFFERED
        base = self._writes[position]
        # Only a Bitemporal opening composes, so this slot holds the insert
        # itself, which the amendment leaves an insert.
        assert isinstance(base, KeyedInsert)
        instruction = item.instruction
        merged = replace(
            base,
            instruction=_merge_assignment_into_insert(
                base.instruction, instruction, self._key_name(instruction.target)
            ),
        )
        apart = None if self._is_temporal(item.target) else self._registry.apart_from_opening(item)
        self._combine_at(family, position, item, merged, apart)
        return BufferOutcome.BUFFERED

    def _cancel_opening(self, family: FamilyKey, position: int) -> BufferOutcome:
        """Drop the pending insert at ``position`` that composition left
        nothing of, with every write of its object standing apart after it,
        each of which its insertion authorized."""
        insert = self._writes[position]
        assert insert is not None  # a pending insert is live
        key = insert.object_key
        for slot, write in tuple(self._slots(family)):
            if slot >= position and write.object_key == key:
                self._vacate(family, slot)
        return BufferOutcome.CANCELLED_PENDING_INSERT

    def _combine_claimed(self, item: _Claimed, family: FamilyKey, outcome: ClaimOutcome) -> None:
        """Combine ``item`` with the write pending at its own scope, or open
        that scope, as admission's ``outcome`` decided: assignments merge in
        authored order, a destruction supersedes the assignments buffered
        before it, and a repeated destruction of one scope and region adds
        nothing.

        Which write ``item`` meets is decided by what it settles against and
        never by its key alone, so writes of two states of one key may
        interleave without either displacing the other. A write an insertion
        authorized meets an observed write of the same state as its peer, and
        the survivor keeps the observed write's evidence.
        """
        writes = self._writes
        scope = item.claim_scope
        assert scope is not None  # admission gave every claimed write its scope
        index = self._claimed_at(family, scope)
        if index is None or outcome == "admit":
            self._append(item, family)
            return
        base = writes[index]
        assert isinstance(base, LicensedWrite)
        if outcome == "deduplicate":
            # The repeated destruction says what the first said, at its place.
            self._replace(index, _merged_survivor(base, item, base.instruction))
            return
        if index != self._latest(family):
            self._append(item, family)
            return
        combined = (
            _merged_claimed(base, item)
            if outcome == "coalesce"
            else _merged_survivor(item, base, item.instruction)
        )
        self._combine_at(family, index, item, combined)

    def _add_temporal(
        self,
        item: LicensedWrite[TemporalCoverageAuthority],
        arriving: TemporalIntent[TemporalCoverageAuthority],
        family: FamilyKey,
    ) -> None:
        """Compose ``item``, which keeps ``arriving``, with its object's latest
        pending write against existing coverage, or buffer it alone as the
        object's first, or apart where that write is not the object's latest or
        the two cannot share a place.

        A first write stays the admitted write it is until a second arrives,
        which composes the two. While the pending writes keep one observed
        intent, an arriving write of the identical observation over the same
        window takes the claim algebra's outcome instead of another intent; a
        repeated destruction adds nothing at the run's place.
        """
        alone = _alone(item, arriving)
        slot = self._composition_slot(family, item.object_key)
        if slot is None or slot[0] != self._latest(family):
            self._append(alone, family)
            return
        index, held = slot
        key_name = self._key_name(item.target)
        if is_licensed_by(arriving, StateObserved):
            outcome = _observed_run_outcome(held, arriving)
            if outcome == "deduplicate":
                self._replace(index, compact_observed_run(held, item, arriving, key_name))
                return
            if outcome is not None:
                self._combine_at(
                    family, index, item, compact_observed_run(held, item, arriving, key_name), alone
                )
                return
        self._combine_at(
            family, index, item, compose_temporal_write(held, item, arriving, key_name), alone
        )

    def _admits_temporal(
        self,
        entity: CompiledEntity,
        family: FamilyKey,
        key: ObjectKey,
        arriving: TemporalIntent[TemporalCoverageAuthority],
    ) -> bool:
        """Whether a write of temporal object ``key`` against its existing
        coverage, keeping ``arriving``, composes with that object's pending
        writes — every one of them, overwritten ones included.

        Observed writes and those an insertion authorized compose with each
        other by the window algebra
        (:func:`~parallax.core._execution._unit_work.claims.admits_composed`). A
        target write meets each other write of the object on its own terms:

        * over exactly its window, the two start from one state — the caller's
          stated Transaction-Time start and the observed rectangle's agreeing —
          and no assignment follows a destruction;
        * over a disjoint window, adjacent ones included, the two are separate
          operations, unless an observed rectangle holds the caller's start at
          another Transaction-Time start, which no current coverage can satisfy;
        * over any other overlapping window, never.

        An observed write whose source continues through what this attempt's
        completed writes left is judged by the current row the attempt holds
        there, not by the rectangle its source observed.
        """
        intents = self._intents(family, key)
        if not intents:
            return True
        targeted = isinstance(arriving.authority, TxStartConditioned)
        scope = _observed_scope(arriving)
        write_intent = arriving.write_intent
        if not targeted and not any(
            isinstance(prior.authority, TxStartConditioned) for prior in intents
        ):
            return admits_composed(_scoped(intents), scope, write_intent) != "incompatible"
        start = self._starting_revision(entity, key, arriving)
        untargeted: list[tuple[ObjectStateKey | None, WriteIntent]] = []
        for prior in intents:
            if not targeted and not isinstance(prior.authority, TxStartConditioned):
                untargeted.append((_observed_scope(prior), prior.write_intent))
            elif not self._separable(entity, key, prior, arriving, start):
                return False
        return admits_composed(untargeted, scope, write_intent) != "incompatible"

    def _separable(
        self,
        entity: CompiledEntity,
        key: ObjectKey,
        prior: TemporalIntent[TemporalCoverageAuthority],
        arriving: TemporalIntent[TemporalCoverageAuthority],
        start: object | None,
    ) -> bool:
        """Whether the write keeping ``arriving``, from Transaction-Time
        ``start``, can stand beside the pending write that keeps ``prior`` —
        two writes of one temporal object, at least one a caller addressed —
        as one exact-window operation, or as separate ones over disjoint
        windows (:meth:`_admits_temporal`)."""
        prior_window = prior.write_intent.valid_time_window
        window = arriving.write_intent.valid_time_window
        if prior_window == window:
            return (
                not (
                    prior.write_intent.kind == "destructive"
                    and arriving.write_intent.kind == "assignment"
                )
                and start is not None
                and self._starting_revision(entity, key, prior) == start
            )
        # Writes without Valid Time span the whole axis, so every two of an
        # object's are equal and only Valid-Time windows differ.
        assert prior_window is not None and window is not None
        if prior_window.overlaps(window):
            return False
        return self._rectangle_admits(entity, key, prior, prior_window, arriving) and (
            self._rectangle_admits(entity, key, arriving, window, prior)
        )

    def _rectangle_admits(
        self,
        entity: CompiledEntity,
        key: ObjectKey,
        conditioned: TemporalIntent[TemporalCoverageAuthority],
        window: TimeInterval,
        other: TemporalIntent[TemporalCoverageAuthority],
    ) -> bool:
        """Whether ``other``'s observed rectangle — or, where its source
        continues, the current row the attempt holds — where it holds
        ``window``'s start, stands at the Transaction-Time start a caller
        stated for ``conditioned``. A write no caller conditioned states no
        start to disagree with, and one that observed nothing holds no
        rectangle to disagree."""
        authority = conditioned.authority
        observed = _retained_observation(other)
        if not isinstance(authority, TxStartConditioned) or observed is None:
            return True
        observation = observed.evidence
        if not isinstance(observation, TemporalObservation):
            return True
        shape = self._temporal_facet.shape(entity.identity)
        assert isinstance(shape, temporal_read.Bitemporal)  # disjoint windows are Valid Time's
        if observed.invalidated:
            held = self._held_at(key, shape, window.start)
            return held is None or authority.holds(milestone_edge(shape, held, None).tx_time)
        predecessor = observation.predecessor
        coverage = valid_time_coverage(shape, predecessor, None)
        assert coverage is not None  # a Bitemporal observation lies on Valid Time
        if not coverage.contains(window.start):
            return True
        return authority.holds(milestone_edge(shape, predecessor, None).tx_time)

    def _starting_revision(
        self,
        entity: CompiledEntity,
        key: ObjectKey,
        intent: TemporalIntent[TemporalCoverageAuthority],
    ) -> object | None:
        """The Transaction-Time start the pending or arriving write of
        temporal object ``key`` keeping ``intent`` requires of the coverage at
        its window's start: its caller's, the observed rectangle's own, or,
        where its source continues through what the attempt's completed
        writes left, that of the current row the attempt holds there. An
        insertion's write states none, and neither does a continuing one whose
        row there the attempt does not hold."""
        match intent.authority:
            case TxStartConditioned(revision=revision):
                return revision
            case InsertionAuthorized():
                return None
            case StateObserved(retained_observation=observed):
                observation = observed.evidence
                if not isinstance(observation, TemporalObservation):
                    return None
                shape = self._temporal_facet.shape(entity.identity)
                assert isinstance(
                    shape, temporal_read.TransactionTimeOnly | temporal_read.Bitemporal
                )
                if observed.invalidated:
                    window = intent.write_intent.valid_time_window
                    held = self._held_at(key, shape, None if window is None else window.start)
                    return None if held is None else milestone_edge(shape, held, None).tx_time
                return milestone_edge(shape, observation.predecessor, None).tx_time

    def _held_at(
        self,
        key: ObjectKey,
        shape: temporal_read.TransactionTimeOnly | temporal_read.Bitemporal,
        instant: dt.datetime | None,
    ) -> PredecessorRow | None:
        """The current row of ``key`` holding Valid-Time ``instant`` — its one
        current row without Valid Time — among those the attempt's completed
        writes produced and hold, if any."""
        for row in self._registry.planning_ownership(concluding=False).current_rows(key, None):
            coverage = valid_time_coverage(shape, row, None)
            if instant is None or coverage is None or coverage.contains(instant):
                return row
        return None

    def _states_window(
        self, family: FamilyKey, key: ObjectKey, window: TimeInterval | None
    ) -> bool:
        """Whether a pending write of temporal object ``key`` states exactly
        ``window`` as its own."""
        return any(
            prior.write_intent.valid_time_window == window for prior in self._intents(family, key)
        )

    def _intents(
        self, family: FamilyKey, key: ObjectKey
    ) -> tuple[TemporalIntent[TemporalCoverageAuthority], ...]:
        """Every intent the pending writes of temporal object ``key`` against
        its existing coverage keep, in authored order."""
        return tuple(
            intent
            for _, write in self._slots(family)
            if isinstance(write, LicensedWrite | ComposedTemporalWrite) and write.object_key == key
            for intent in _coverage_write(write).intents
        )

    def _composition(self, family: FamilyKey, key: ObjectKey) -> TemporalCoverageWrite | None:
        """The latest pending write of temporal object ``key`` against its
        existing coverage — one alone, or a composition — if any."""
        slot = self._composition_slot(family, key)
        return None if slot is None else slot[1]

    def _composition_slot(
        self, family: FamilyKey, key: ObjectKey
    ) -> tuple[int, TemporalCoverageWrite] | None:
        """Temporal object ``key``'s latest slot of writes against its
        existing coverage, with its position, if any: every licensed write of
        a temporal object is one."""
        latest = None
        for position, write in self._slots(family):
            if isinstance(write, LicensedWrite | ComposedTemporalWrite) and write.object_key == key:
                latest = position, _coverage_write(write)
        return latest

    def _is_temporal(self, entity: CompiledEntity) -> bool:
        """Whether ``entity`` is temporal, so a write of its existing coverage
        composes by object rather than by claimed scope."""
        return isinstance(
            self._temporal_facet.shape(entity.identity),
            temporal_read.TransactionTimeOnly | temporal_read.Bitemporal,
        )

    def _is_bitemporal(self, entity: CompiledEntity) -> bool:
        return isinstance(self._temporal_facet.shape(entity.identity), temporal_read.Bitemporal)

    def _key_name(self, entity: CompiledEntity) -> str:
        position = self._families.entity(entity.identity)
        if position is None:  # pragma: no cover - the facet covers every accepted Entity
            raise ValueError(f"{entity.identity.canonical}: the model declares no such entity")
        return position.primary_key.identity.name

    def _clear_buffer(self) -> None:
        self._writes.clear()
        self._pending_by_object.clear()
        self._positions = None


def _coverage_write(
    write: LicensedWrite[WriteAuthority] | ComposedTemporalWrite,
) -> TemporalCoverageWrite:
    """``write``, a pending write of a temporal object against its existing
    coverage."""
    assert (
        isinstance(write, ComposedTemporalWrite)
        or is_licensed_by(write, StateObserved)
        or is_licensed_by(write, InsertionAuthorized)
        or is_licensed_by(write, TxStartConditioned)
    )  # an object's temporal slot holds its writes against its coverage
    return write


def _as_opening(write: _PendingItem) -> ComposedBitemporalOpening:
    """``write``, a still-pending Bitemporal insert, as the opening its
    insertion's edits compose over."""
    if isinstance(write, ComposedBitemporalOpening):
        return write
    assert isinstance(write, KeyedInsert)  # a pending insertion holds its insert
    return ComposedBitemporalOpening(insert=write, transform=NO_TRANSFORM, intents=())


def _alone(
    item: LicensedWrite[TemporalCoverageAuthority],
    arriving: TemporalIntent[TemporalCoverageAuthority],
) -> TemporalCoverageWrite:
    """``item`` as its object's one write against existing coverage, keeping
    ``arriving``: the write itself, or a composition of it alone where it
    writes less than the window ``arriving`` claims."""
    if item.instruction.valid_time_window == arriving.write_intent.valid_time_window:
        return item
    return ComposedTemporalWrite(
        target=item.target,
        object_key=item.object_key,
        intents=(arriving,),
        transform=item.transform,
        selection=item.selection,
    )


def _destroys(write: _PendingItem, key: ObjectKey) -> bool:
    """Whether ``write`` is a pending write of object ``key`` against its
    existing state that destroys some of it."""
    if isinstance(write, ComposedTemporalWrite):
        return write.object_key == key and any(
            intent.write_intent.kind == "destructive" for intent in write.intents
        )
    return (
        isinstance(write, LicensedWrite)
        and write.object_key == key
        and write.instruction.mutation in DESTRUCTIVE_MUTATIONS
    )


def _scoped(
    intents: tuple[TemporalIntent[TemporalCoverageAuthority], ...],
) -> Iterator[tuple[ObjectStateKey | None, WriteIntent]]:
    """Each of ``intents`` as the scope it claims and the intent it states
    over its window."""
    return ((_observed_scope(prior), prior.write_intent) for prior in intents)


def _observed_run_outcome(
    held: TemporalCoverageWrite, arriving: TemporalIntent[StateObserved]
) -> ClaimOutcome | None:
    """What the claim algebra makes of ``arriving`` against ``held``'s initial
    observed run — ``held`` keeping one observed intent of the identical
    observation over the same window — or ``None`` where ``held`` is no such
    run."""
    intents = held.intents
    if len(intents) != 1:
        return None
    (only,) = intents
    if (
        _retained_observation(only) is not arriving.authority.retained_observation
        or only.write_intent.valid_time_window != arriving.write_intent.valid_time_window
    ):
        return None
    outcome = admits(only.write_intent, arriving.write_intent)
    # Admission refused an assignment after the run's destruction before it
    # composed anything.
    assert outcome != "incompatible"
    return outcome


def _observed_scope(intent: TemporalIntent[TemporalCoverageAuthority]) -> ObjectStateKey | None:
    observed = _retained_observation(intent)
    return None if observed is None else observed.key


def _retained_observation(
    intent: TemporalIntent[TemporalCoverageAuthority],
) -> RetainedObservation | None:
    match intent.authority:
        case StateObserved(retained_observation=observed):
            return observed
        case InsertionAuthorized() | TxStartConditioned():
            return None


def _merge_assignment_into_insert(
    insert: PreparedKeyedInstruction, assigned: PreparedKeyedInstruction, key_name: str
) -> PreparedKeyedInstruction:
    """Overlay ``assigned``'s non-key row fields onto ``insert``'s row.

    The coalesced write keeps the insert's mutation verb and Valid-Time window
    (so it still opens a current milestone / fully-current rectangle at
    settling per temporal flavor) but carries the FINAL values — no
    ``INSERT`` + ``UPDATE``.
    """
    (row,) = insert.rows
    (overlay,) = assigned.rows
    key = overlay.selection.members.shape.position(key_name)
    if key is not None:
        overlay = overlay.without(1 << key)
    return derive_keyed_instruction(
        insert, (row.with_members_of(overlay),), assigns=insert.assigns or assigned.assigns
    )


def _merged_claimed(base: _Claimed, arriving: _Claimed) -> _Claimed:
    """``base`` carrying ``arriving``'s assignments too, later value winning.

    The surviving write keeps ``base``'s position, window, and claim — the
    two claim one scope over one window, which is what let them coalesce — and
    gains the merged row under the verb they leave (:func:`_coalesced`).
    """
    (row,) = base.instruction.rows
    (overlay,) = arriving.instruction.rows
    return _merged_survivor(
        base,
        arriving,
        _coalesced(base.instruction, arriving.instruction, row.with_members_of(overlay)),
    )


def _merged_survivor(
    first: _Claimed, second: _Claimed, instruction: PreparedKeyedInstruction
) -> _Claimed:
    """``instruction`` in the write of whichever of two writes of one scope
    a caller conditioned, else whichever a read authorized — ``first`` where
    both or neither were — retaining the exact source evidence of both.

    A caller's condition outranks a read's evidence because it must still be
    met whatever the survivor writes. A read's evidence outranks an insertion's
    authority, since the two settle against the same state. Sources resolving
    to one scope may have observed different states, or published equal but
    distinct evidence, so the survivor keeps every source's evidence by
    identity rather than the one its own write held.
    """
    match first.authority, second.authority:
        case (VersionConditioned() | TxStartConditioned(), _):
            survivor, other = first, second
        case (_, VersionConditioned() | TxStartConditioned()) | (InsertionAuthorized(), _):
            survivor, other = second, first
        case _:
            survivor, other = first, second
    match survivor.authority:
        case StateObserved() | UnversionedLocked() | VersionConditioned() as authority:
            evidence = distinct_evidence((authority.source_evidence, other.source_evidence))
            if evidence is not authority.source_evidence:
                authority = replace(authority, source_evidence=evidence)
            return replace(survivor, instruction=instruction, authority=authority)
        case InsertionAuthorized() | TxStartConditioned():
            # Only a pair of insertion-authorized writes leaves one of them
            # surviving, and insertion authority holds no Read Evidence.
            return replace(survivor, instruction=instruction)


def _coalesced(
    base: PreparedKeyedInstruction, arriving: PreparedKeyedInstruction, merged: ManagedRow
) -> PreparedKeyedInstruction:
    """``base`` over the ``merged`` row, replacing where either write did: a
    replacement's complete state overlaid by an amendment, or overlaying one,
    is still the complete state a replacement establishes over its window."""
    assigns = base.assigns or arriving.assigns
    if arriving.mutation not in REPLACE_MUTATIONS or base.mutation in REPLACE_MUTATIONS:
        return derive_keyed_instruction(base, (merged,), assigns=assigns)
    bounded = base.mutation.endswith("Until")
    return derive_keyed_instruction(
        base, (merged,), mutation="replaceUntil" if bounded else "replace", assigns=assigns
    )


def _beside_pending_insertion(key: ObjectKey) -> UsageError:
    return write_evidence_refusal(
        WRITE_EVIDENCE_ALREADY_CLAIMED,
        key,
        "this transaction has a pending insert of this object's key, and a write a read "
        "authorized changes neither the row that read observed nor the one the insert "
        "opens; write the inserted row through the value the insert took",
    )


def _already_claimed(key: ObjectKey) -> UsageError:
    return write_evidence_refusal(
        WRITE_EVIDENCE_ALREADY_CLAIMED,
        key,
        "a write already buffered in this transaction cannot be composed with this one — an "
        "assignment after a destructive intent over its window resurrects nothing, and a "
        "destructive intent composes only with writes of exactly its own window; read the row "
        "through this transaction to flush the buffered intent and settle against fresh state",
    )
