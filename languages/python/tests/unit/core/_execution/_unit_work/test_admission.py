"""Write admission (`m-unit-work` "Observed-State Coalescing"), observed at the
owner's interface where the write verbs cannot say it precisely: when a
target write's stated revision is held, how a planned buffer drains into the
insertions its source registry keeps, and the window rules a temporal
object's target writes meet that the verb matrices do not reach. What a caller sees through
the verbs is the snapshot and API suites'."""

from __future__ import annotations

import dataclasses
import datetime as dt
from collections.abc import Callable
from decimal import Decimal
from typing import TYPE_CHECKING

import pytest

from parallax.conformance.class_models import MODELS as CLASS_MODELS
from parallax.core import UsageError
from parallax.core._execution._unit_work._write_ownership import (
    INSERTION_AUTHORITY_INVALID,
    NO_INSERTION_AUTHORITY,
    KeyedWriteRefusalAdvice,
)
from parallax.core._execution._unit_work.admission import (
    BufferOutcome,
    HoldStatedRevision,
    WriteAdmission,
)
from parallax.core._execution._unit_work.claims import WriteIntent
from parallax.core._execution._unit_work.evidence import (
    InsertionIdentity,
    ParticipationToken,
    ReadEvidence,
)
from parallax.core._execution._unit_work.instructions import (
    TargetMutation,
)
from parallax.core._execution._unit_work.preparation import (
    WIRE,
    PreparedKeyedInstruction,
)
from parallax.core._execution._unit_work.row_acquisition import RetainedStartingRow
from parallax.core._execution._unit_work.source_registry import SourceRegistry
from parallax.core._execution._unit_work.write_items import (
    AdmittedWrite,
    CallerConditioned,
    ComposedBitemporalOpening,
    ComposedTemporalWrite,
    InsertionAuthorized,
    KeyedInsert,
    LicensedWrite,
    StateObserved,
    TemporalCoverageWrite,
    TemporalIntent,
    TxStartConditioned,
    UnversionedLocked,
    VersionConditioned,
    WriteAuthority,
    is_licensed_by,
    target_write,
)
from parallax.core.internal import inheritance, temporal_read
from parallax.core.internal.base import INFINITY
from parallax.core.internal.entity._model import model_of
from parallax.core.internal.metamodel import EntityIdentity, Metamodel
from parallax.core.internal.planned_step import (
    ObjectKey,
    PredecessorRow,
    TemporalObservation,
    VersionObservation,
)
from parallax.core.internal.planned_step.keys import (
    TemporalObjectStateKey,
    VersionedObjectStateKey,
)
from parallax.core.internal.planned_step.managed_row import named_members
from parallax.core.internal.planned_step.steps import INFINITY as PLANNED_INFINITY
from parallax.core.internal.planned_step.steps import Finite
from parallax.core.internal.planned_step.write_effects import (
    OPEN_BITEMPORAL_ENDS,
    Openings,
    TemporalRowCoordinates,
    WriteEffects,
)
from parallax.core.internal.temporal_read import Edge, TimeInterval
from parallax.core.internal.unit_work import (
    KeyedMutation,
    KeyedWriteInstruction,
    RetainedObservation,
    TargetWriteInstruction,
    admitted_write,
)
from tests._support.errors import raises_code
from tests._support.planner_probes import (
    admit,
    admit_licensed,
    object_source,
    source_registry,
    write_admission,
)
from tests._support.write_preparation import prepare_instruction, write_preparation_of
from tests.unit._corpus_model_support import corpus_records, formed
from tests.unit.core._execution._unit_work._temporal_targets_support import (
    APR,
    AUG,
    DEC,
    ENTITY,
    FEB,
    JAN,
    JUL,
    JUN,
    LATER,
    MAR,
    MAY,
    OBJECT,
    OCT,
    POSITION,
    RESTATED,
    SEP,
    START,
    T0,
    T1,
    WHOLE,
    addressed_write,
    observed_write,
    rectangle,
    retained,
)

_ACCOUNT = formed(corpus_records()["account"])
_ACCOUNT_ENTITY = EntityIdentity("parallax.compatibility", "Account")
_PERSON = model_of(CLASS_MODELS["person"])
_PERSON_ENTITY = EntityIdentity("parallax.compatibility", "Person")
_BALANCE = formed(corpus_records()["balance"])
_BALANCE_OBJECT = ObjectKey(EntityIdentity("parallax.compatibility", "Balance"), (("id", 1),))
_INSERTED_AT = dt.datetime(2024, 1, 10, tzinfo=dt.UTC)


def _admitted(
    *writes: AdmittedWrite, meta: Metamodel = POSITION, registry: SourceRegistry | None = None
) -> WriteAdmission:
    admission = write_admission(meta, registry)
    _admit(admission, *writes)
    return admission


def _admit(admission: WriteAdmission, *writes: AdmittedWrite) -> None:
    for write in writes:
        admit(admission, write)


def _refused(admission: WriteAdmission, write: LicensedWrite[WriteAuthority]) -> None:
    with raises_code(UsageError, "write-evidence-already-claimed"):
        admit_licensed(admission, write)


def _account(account_id: int) -> ObjectKey:
    return ObjectKey(_ACCOUNT_ENTITY, (("id", account_id),))


def _account_observed(
    account_id: int, version: int
) -> LicensedWrite[StateObserved | UnversionedLocked]:
    prepared = prepare_instruction(
        KeyedWriteInstruction("amend", "Account", {"id": account_id, "owner": "Bo"}),
        write_preparation_of(_ACCOUNT),
        WIRE,
    )
    assert isinstance(prepared, PreparedKeyedInstruction)
    state = VersionedObjectStateKey(_account(account_id), version)
    return admitted_write(
        prepared, RetainedObservation(state, VersionObservation(version), None), state.object
    )


def _account_target(
    account_id: int, version: int, mutation: TargetMutation = "amend"
) -> LicensedWrite[VersionConditioned]:
    members: dict[str, object] = {"balance": "1.00"} if mutation == "amend" else {}
    prepared = prepare_instruction(
        TargetWriteInstruction(
            mutation, "Account", {"id": account_id, **members}, if_version=version
        ),
        write_preparation_of(_ACCOUNT),
        WIRE,
    )
    item = target_write(prepared, inheritance.inheritance_facet_of(_ACCOUNT))
    assert is_licensed_by(item, VersionConditioned)
    return item


def _account_insert(account_id: int) -> KeyedInsert:
    prepared = prepare_instruction(
        KeyedWriteInstruction(
            "insert", "Account", {"id": account_id, "owner": "N", "balance": "5.00"}
        ),
        write_preparation_of(_ACCOUNT),
        WIRE,
    )
    assert isinstance(prepared, PreparedKeyedInstruction)
    return admitted_write(prepared, None, _account(account_id))


def _account_amend(account_id: int) -> PreparedKeyedInstruction:
    prepared = prepare_instruction(
        KeyedWriteInstruction("amend", "Account", {"id": account_id, "owner": "Cy"}),
        write_preparation_of(_ACCOUNT),
        WIRE,
    )
    assert isinstance(prepared, PreparedKeyedInstruction)
    return prepared


# --------------------------------------------------------------------------- #
# A target write's revision is held once acceptance leaves it unproven.  #
# --------------------------------------------------------------------------- #
class _Holds:
    def __init__(self) -> None:
        self.held: list[LicensedWrite[CallerConditioned]] = []

    def __call__[A: CallerConditioned](self, item: LicensedWrite[A], /) -> LicensedWrite[A]:
        self.held.append(item)
        return item

    def admit(self, admission: WriteAdmission, item: AdmittedWrite) -> None:
        if is_licensed_by(item, VersionConditioned) or is_licensed_by(item, TxStartConditioned):
            admission.admit_target(item, hold_stated_revision=self)
        else:
            admit(admission, item)


def test_a_pending_write_of_the_targets_state_proves_it_before_its_revision_is_held() -> None:
    hold = _Holds()
    admission = _admitted()
    first = addressed_write(value="150.00")
    hold.admit(admission, first)
    # A second write over exactly that window starts from the state the first
    # does; one refused for another stated start is never held.
    hold.admit(admission, addressed_write(value="175.00"))
    with pytest.raises(UsageError):
        hold.admit(admission, addressed_write(tx_start=T1, value="1.00"))
    assert hold.held == [first]

    versioned = _admitted(meta=_ACCOUNT)
    hold.admit(versioned, _account_observed(1, 3))
    hold.admit(versioned, _account_target(1, 3))
    alone = _account_target(2, 3)
    hold.admit(versioned, alone)
    assert hold.held == [first, alone]


class _Refused(Exception):
    pass


def _refuse[A: CallerConditioned](item: LicensedWrite[A], /) -> LicensedWrite[A]:
    raise _Refused(item)


@pytest.mark.parametrize("condition", ["version", "tx-start"])
def test_a_refused_hold_buffers_nothing_of_its_write(condition: str) -> None:
    admission = _admitted(meta=_ACCOUNT if condition == "version" else POSITION)
    write = _account_target(1, 3) if condition == "version" else addressed_write(value="1.00")
    with pytest.raises(_Refused):
        admission.admit_target(write, hold_stated_revision=_refuse)
    assert admission.composed_writes() == ()
    assert not admission


@pytest.mark.parametrize("condition", ["version", "tx-start"])
def test_a_held_write_is_buffered_as_its_hold_answered_it(condition: str) -> None:
    admission = _admitted(meta=_ACCOUNT if condition == "version" else POSITION)
    write = _account_target(1, 3) if condition == "version" else addressed_write(value="1.00")
    answered: list[LicensedWrite[CallerConditioned]] = []

    def answering[A: CallerConditioned](item: LicensedWrite[A], /) -> LicensedWrite[A]:
        held = dataclasses.replace(item)
        answered.append(held)
        return held

    admission.admit_target(write, hold_stated_revision=answering)
    (held,) = answered
    (buffered,) = admission.composed_writes()
    assert buffered is held


def test_an_inserted_objects_target_is_refused_before_its_conflicts_or_its_hold() -> None:
    hold = _Holds()
    admission = _admitted(meta=_ACCOUNT)
    admission.admit_insert(_account_insert(1), insertion_advice=None)
    admission.drain_planned()
    # A pending write of another state of the object would also refuse it.
    hold.admit(admission, _account_observed(1, 1))
    with raises_code(UsageError, "write-evidence-inserted"):
        hold.admit(admission, _account_target(1, 7))
    assert hold.held == []


# --------------------------------------------------------------------------- #
# A planned buffer drains its insertions into the source registry.         #
# --------------------------------------------------------------------------- #
def test_a_batch_composition_left_nothing_of_still_needs_its_flush() -> None:
    admission = _admitted(meta=_ACCOUNT)
    assert not admission
    identity = admission.admit_insert(_account_insert(9), insertion_advice=None)
    deletion = prepare_instruction(
        KeyedWriteInstruction("delete", "Account", {"id": 9}), write_preparation_of(_ACCOUNT), WIRE
    )
    assert isinstance(deletion, PreparedKeyedInstruction)
    assert identity is not None
    outcome = admit_licensed(
        admission, admitted_write(deletion, None, _account(9), insertion=identity)
    )
    assert outcome is BufferOutcome.CANCELLED_PENDING_INSERT
    assert admission
    assert admission.composed_writes() == ()
    admission.drain_planned()
    assert not admission


def _person(person_id: int) -> ObjectKey:
    return ObjectKey(_PERSON_ENTITY, (("id", person_id),))


def _person_write(
    person_id: int, source: ReadEvidence
) -> LicensedWrite[StateObserved | UnversionedLocked]:
    prepared = prepare_instruction(
        KeyedWriteInstruction("amend", "Person", {"id": person_id, "name": "Grace"}),
        write_preparation_of(_PERSON),
        WIRE,
    )
    assert isinstance(prepared, PreparedKeyedInstruction)
    return admitted_write(prepared, _person(person_id), _person(person_id), source=source)


def test_coalesced_unversioned_writes_keep_every_distinct_source_evidence() -> None:
    participation = ParticipationToken()
    first, other, coalesced = (
        object_source(_person(person_id), participation) for person_id in (1, 2, 1)
    )
    assert first == coalesced and first is not coalesced
    admission = _admitted(
        _person_write(1, first),
        _person_write(2, other),
        _person_write(1, coalesced),
        _person_write(1, first),
        meta=_PERSON,
    )
    one, two = admission.composed_writes()
    assert is_licensed_by(one, UnversionedLocked) and is_licensed_by(two, UnversionedLocked)
    assert [tuple(map(id, write.source_evidence)) for write in (one, two)] == [
        (id(first), id(coalesced)),
        (id(other),),
    ]
    admission.drain_planned()
    assert admission.composed_writes() == ()


def test_discard_drops_the_buffer_and_leaves_the_registrys_insertions_alone() -> None:
    registry = source_registry(_PERSON)
    admission = _admitted(
        _person_write(1, object_source(_person(1))), meta=_PERSON, registry=registry
    )
    insertion = prepare_instruction(
        KeyedWriteInstruction("insert", "Person", {"id": 9, "name": "Ada"}),
        write_preparation_of(_PERSON),
        WIRE,
    )
    assert isinstance(insertion, PreparedKeyedInstruction)
    identity = admission.admit_insert(
        admitted_write(insertion, None, _person(9)), insertion_advice=None
    )
    assert identity is not None
    admission.discard()
    assert not admission
    assert admission.composed_writes() == ()
    # Clearing the insertions is the registry's own step of an attempt's discard.
    assert registry.insertion_anchor(identity) is None


def _stored_insertion_across_two_rows() -> WriteAdmission:
    registry = source_registry(POSITION)
    admission = _admitted(registry=registry)
    admission.admit_insert(_position_insert(), insertion_advice=_OPENER)
    admission.drain_planned()
    split = TemporalRowCoordinates(ENTITY, (1,), (Finite(instant=JUN), PLANNED_INFINITY))
    tail = TemporalRowCoordinates(ENTITY, (1,), OPEN_BITEMPORAL_ENDS)
    registry.complete_write(WriteEffects(opened=Openings(continued=(split, tail))))
    return admission


def _position_insert() -> KeyedInsert:
    prepared = prepare_instruction(
        KeyedWriteInstruction(
            "insert", "Position", {"id": 1, "acctNum": "A", "value": "1.00"}, FEB
        ),
        write_preparation_of(POSITION),
        WIRE,
    )
    assert isinstance(prepared, PreparedKeyedInstruction)
    return admitted_write(prepared, None, OBJECT)


@pytest.mark.parametrize("earlier", [True, False], ids=["both-rows", "later-only"])
def test_a_composed_removal_reaches_the_whole_insertion_only_with_every_row(
    earlier: bool,
) -> None:
    # The later rectangle is destroyed first and the earlier one after it;
    # only both together remove what the insertion opened, so only then is
    # its next insertion no repeat.
    admission = _stored_insertion_across_two_rows()
    later = retained(rectangle(JUN, INFINITY, "1.00", tx_start=_INSERTED_AT))
    earlier_rectangle = retained(rectangle(FEB, JUN, "1.00", tx_start=_INSERTED_AT))
    _admit(admission, observed_write("terminate", later, valid_from=JUN, until=None))
    if earlier:
        _admit(
            admission,
            observed_write("terminateUntil", earlier_rectangle, valid_from=FEB, until=JUN),
        )
    if not earlier:
        with pytest.raises(UsageError, match="amend the opener"):
            admission.admit_insert(_position_insert(), insertion_advice=None)
        return
    admission.admit_insert(_position_insert(), insertion_advice=None)
    assert isinstance(admission.composed_writes()[-1], KeyedInsert)


# --------------------------------------------------------------------------- #
# Buffering an insert refuses a repeat or answers the identity it issued.     #
# --------------------------------------------------------------------------- #
_OPENER = KeyedWriteRefusalAdvice(
    not_stored="not stored", already_stored="already stored", repeated_insert="amend the opener"
)
_REPEATER = KeyedWriteRefusalAdvice(
    not_stored="not stored", already_stored="already stored", repeated_insert="amend the repeat"
)
_POSITION_ROW = TemporalRowCoordinates(ENTITY, (1,), OPEN_BITEMPORAL_ENDS)


@pytest.mark.parametrize(
    ("meta", "insert", "stored_rows"),
    [
        (_ACCOUNT, lambda: _account_insert(9), ()),
        (_BALANCE, lambda: _balance_insert(), ()),
        (POSITION, _position_insert, (_POSITION_ROW,)),
    ],
    ids=["non-temporal", "transaction-time-only", "bitemporal"],
)
def test_a_repeated_insert_is_refused_with_its_openers_advice_and_changes_nothing(
    meta: Metamodel, insert: Callable[[], KeyedInsert], stored_rows: tuple[TemporalRowCoordinates]
) -> None:
    registry = source_registry(meta)
    admission = _admitted(meta=meta, registry=registry)
    identity = admission.admit_insert(insert(), insertion_advice=_OPENER)
    assert identity is not None
    for stored in (False, True):
        if stored:
            # Stored, its coverage still repeats it.
            admission.drain_planned()
            registry.complete_write(WriteEffects(opened=Openings(continued=stored_rows)))
        pending = admission.composed_writes()
        with raises_code(UsageError, "write-value-already-stored") as refusal:
            admission.admit_insert(insert(), insertion_advice=_REPEATER)
        assert refusal.value.args[1].endswith("amend the opener")
        assert admission.composed_writes() == pending
        assert registry.insertion_anchor(identity) is not NO_INSERTION_AUTHORITY


def _account_delete_through(
    identity: InsertionIdentity, account_id: int = 9
) -> LicensedWrite[InsertionAuthorized]:
    prepared = prepare_instruction(
        KeyedWriteInstruction("delete", "Account", {"id": account_id}),
        write_preparation_of(_ACCOUNT),
        WIRE,
    )
    assert isinstance(prepared, PreparedKeyedInstruction)
    return admitted_write(prepared, None, _account(account_id), insertion=identity)


def _balance_terminate_through(identity: InsertionIdentity) -> LicensedWrite[InsertionAuthorized]:
    prepared = prepare_instruction(
        KeyedWriteInstruction("terminate", "Balance", {"id": 1}),
        write_preparation_of(_BALANCE),
        WIRE,
    )
    assert isinstance(prepared, PreparedKeyedInstruction)
    return admitted_write(prepared, None, _BALANCE_OBJECT, insertion=identity)


@pytest.mark.parametrize(
    ("meta", "insert", "removal"),
    [
        (_ACCOUNT, lambda: _account_insert(9), _account_delete_through),
        (_BALANCE, lambda: _balance_insert(), _balance_terminate_through),
    ],
    ids=["non-temporal", "transaction-time-only"],
)
def test_an_insert_after_a_pending_whole_removal_follows_it_as_a_first_opening(
    meta: Metamodel,
    insert: Callable[[], KeyedInsert],
    removal: Callable[[InsertionIdentity], LicensedWrite[InsertionAuthorized]],
) -> None:
    registry = source_registry(meta)
    admission = _admitted(meta=meta, registry=registry)
    stored = admission.admit_insert(insert(), insertion_advice=_OPENER)
    assert stored is not None
    admission.drain_planned()
    _admit(admission, removal(stored))
    again = admission.admit_insert(insert(), insertion_advice=_REPEATER)
    assert again is not None and again is not stored
    assert isinstance(admission.composed_writes()[-1], KeyedInsert)
    assert registry.insertion_anchor(stored) is NO_INSERTION_AUTHORITY
    # The reinsertion keeps its authored place after the removal, so the
    # removal retires nothing of it, and a further insert repeats it.
    admission.drain_planned()
    assert registry.insertion_anchor(again) is None
    with pytest.raises(UsageError, match="amend the repeat"):
        admission.admit_insert(insert(), insertion_advice=None)


def test_a_pending_reinsertion_claims_from_the_version_an_insert_stores() -> None:
    registry = source_registry(_ACCOUNT)
    admission = _admitted(meta=_ACCOUNT, registry=registry)
    stored = admission.admit_insert(_account_insert(9), insertion_advice=None)
    assert stored is not None
    admission.drain_planned()
    registry.complete_write(WriteEffects(advanced=((VersionedObjectStateKey(_account(9), 1), 2),)))
    _admit(admission, _account_delete_through(stored))
    again = admission.admit_insert(_account_insert(9), insertion_advice=None)
    assert again is not None
    (deletion, _reinsertion) = admission.composed_writes()
    assert is_licensed_by(deletion, InsertionAuthorized)
    assert deletion.claim_scope == VersionedObjectStateKey(_account(9), 2)
    admission.drain_planned()
    _admit(admission, admitted_write(_account_amend(9), None, _account(9), insertion=again))
    (amendment,) = admission.composed_writes()
    assert is_licensed_by(amendment, InsertionAuthorized)
    assert amendment.claim_scope == VersionedObjectStateKey(_account(9), 1)


@pytest.mark.parametrize("flushed", [False, True], ids=["cancelled-pending", "removed-stored"])
def test_an_inserted_objects_target_stays_refused_once_its_insertion_retires(
    flushed: bool,
) -> None:
    registry = source_registry(_ACCOUNT)
    admission = _admitted(meta=_ACCOUNT, registry=registry)
    identity = admission.admit_insert(_account_insert(9), insertion_advice=None)
    assert identity is not None
    if flushed:
        admission.drain_planned()
    _admit(admission, _account_delete_through(identity))
    admission.drain_planned()
    assert registry.insertion_anchor(identity) is NO_INSERTION_AUTHORITY
    with raises_code(UsageError, "write-evidence-inserted"):
        admit_licensed(admission, _account_target(9, 1))


# --------------------------------------------------------------------------- #
# Each pending insert takes only its own object's writes.                     #
# --------------------------------------------------------------------------- #
def _inserted_accounts(admission: WriteAdmission, *account_ids: int) -> list[InsertionIdentity]:
    identities: list[InsertionIdentity] = []
    for account_id in account_ids:
        identity = admission.admit_insert(_account_insert(account_id), insertion_advice=None)
        assert identity is not None
        identities.append(identity)
    return identities


def _amended_through(
    identity: InsertionIdentity, account_id: int
) -> LicensedWrite[InsertionAuthorized]:
    return admitted_write(
        _account_amend(account_id), None, _account(account_id), insertion=identity
    )


def _pending_owners(admission: WriteAdmission) -> list[tuple[object, object]]:
    owners: list[tuple[object, object]] = []
    for write in admission.composed_writes():
        assert isinstance(write, KeyedInsert)
        row = named_members(write.instruction.rows[0])
        owners.append((row["id"], row["owner"]))
    return owners


@pytest.mark.parametrize(
    ("inserted", "cancelled"),
    [((9,), 9), ((9, 1), 9), ((9, 1), 1), ((9, 1, 2), 1)],
    ids=["alone", "first-of-two", "second-of-two", "middle-of-three"],
)
def test_each_pending_insert_folds_and_cancels_only_its_own_objects_writes(
    inserted: tuple[int, ...], cancelled: int
) -> None:
    registry = source_registry(_ACCOUNT)
    admission = _admitted(meta=_ACCOUNT, registry=registry)
    identities = dict(zip(inserted, _inserted_accounts(admission, *inserted), strict=True))
    for account_id, identity in identities.items():
        _admit(admission, _amended_through(identity, account_id))
    outcome = admit_licensed(admission, _account_delete_through(identities[cancelled], cancelled))
    assert outcome is BufferOutcome.CANCELLED_PENDING_INSERT
    assert _pending_owners(admission) == [(id_, "Cy") for id_ in inserted if id_ != cancelled]
    admission.drain_planned()
    assert {id_: registry.insertion_anchor(identity) for id_, identity in identities.items()} == {
        id_: NO_INSERTION_AUTHORITY if id_ == cancelled else None for id_ in inserted
    }


def test_an_object_inserted_again_after_its_cancellation_takes_only_the_later_writes() -> None:
    registry = source_registry(_ACCOUNT)
    admission = _admitted(meta=_ACCOUNT, registry=registry)
    (cancelled,) = _inserted_accounts(admission, 9)
    outcome = admit_licensed(admission, _account_delete_through(cancelled))
    assert outcome is BufferOutcome.CANCELLED_PENDING_INSERT
    (other, again) = _inserted_accounts(admission, 1, 9)
    _admit(admission, _amended_through(again, 9))
    assert _pending_owners(admission) == [(1, "N"), (9, "Cy")]
    outcome = admit_licensed(admission, _account_delete_through(again))
    assert outcome is BufferOutcome.CANCELLED_PENDING_INSERT
    assert _pending_owners(admission) == [(1, "N")]
    admission.drain_planned()
    assert registry.insertion_anchor(other) is None
    assert registry.insertion_anchor(cancelled) is NO_INSERTION_AUTHORITY
    assert registry.insertion_anchor(again) is NO_INSERTION_AUTHORITY


def test_an_edit_composes_into_its_pending_insert_past_an_insert_cancelled_after_it() -> None:
    admission = _admitted(meta=_ACCOUNT)
    kept, cancelled = _inserted_accounts(admission, 1, 9)
    admit_licensed(admission, _account_delete_through(cancelled))
    _admit(admission, _amended_through(kept, 1))
    assert _pending_owners(admission) == [(1, "Cy")]


@pytest.mark.parametrize("beside", [(), (1,)], ids=["alone", "beside-another"])
def test_a_cancelled_pending_insert_takes_no_later_write_of_its_object(
    beside: tuple[int, ...],
) -> None:
    admission = _admitted(meta=_ACCOUNT)
    *_, cancelled = _inserted_accounts(admission, *beside, 9)
    admit_licensed(admission, _account_delete_through(cancelled))
    observed = _account_observed(9, 3)
    assert admit_licensed(admission, observed) is BufferOutcome.BUFFERED
    assert admission.composed_writes()[len(beside) :] == (observed,)


@pytest.mark.parametrize("beside", [(), (1,)], ids=["alone", "beside-another"])
def test_an_unadvised_repeat_of_a_pending_insert_takes_the_writes_after_it(
    beside: tuple[int, ...],
) -> None:
    registry = source_registry(_ACCOUNT)
    admission = _admitted(meta=_ACCOUNT, registry=registry)
    _inserted_accounts(admission, *beside)
    (opener, repeat) = _inserted_accounts(admission, 9, 9)
    _admit(admission, _amended_through(repeat, 9))
    assert _pending_owners(admission) == [*((id_, "N") for id_ in beside), (9, "N"), (9, "Cy")]
    with raises_code(UsageError, INSERTION_AUTHORITY_INVALID, match="no longer stands"):
        admit_licensed(admission, _amended_through(opener, 9))
    admission.drain_planned()
    assert registry.insertion_anchor(repeat) is None


# --------------------------------------------------------------------------- #
# A temporal object's target writes meet every other write of it.   #
# --------------------------------------------------------------------------- #
def test_a_restated_caller_condition_is_kept_once_however_often_it_is_overwritten() -> None:
    first = addressed_write(value="1.00")
    admission = _admitted(first)
    for value in ("2.00", "3.00"):
        _admit(
            admission,
            addressed_write(value=value),
            addressed_write(replaces=True, acctNum="Z", value=value),
        )
    (composed,) = admission.composed_writes()
    assert isinstance(composed, ComposedTemporalWrite)
    assert composed.intents == (
        TemporalIntent(
            WriteIntent("assignment", TimeInterval(MAR, SEP)),
            TxStartConditioned(TemporalObjectStateKey(OBJECT, Edge(tx_time=T0, valid_time=MAR))),
        ),
    )
    assert composed.intents[0].authority is first.authority
    (segment,) = composed.transform.segments
    assert segment.replaces
    assert segment.assigned is not None
    assert named_members(segment.assigned) == {"acctNum": "Z", "value": Decimal("3.00")}


def test_an_observed_write_after_a_target_must_state_its_window_and_start() -> None:
    admission = _admitted(addressed_write(value="150.00"))
    _refused(admission, observed_write("amendUntil", START, until=JUN, value="1.00"))
    _refused(admission, observed_write("amendUntil", RESTATED, value="1.00"))
    _admit(admission, observed_write("amendUntil", START, value="1.00"))


def test_a_target_meeting_any_earlier_unequal_contribution_is_refused() -> None:
    # Pure observed writes compose over unequal windows; a target joining them
    # must agree with every one, not only the latest.
    earlier = _admitted(
        observed_write("amend", START, valid_from=JAN, until=None, value="1.00"),
        observed_write("amendUntil", START, value="2.00"),
    )
    _refused(earlier, addressed_write(value="3.00"))
    target_first = _admitted(
        addressed_write(value="3.00"), observed_write("amendUntil", START, value="2.00")
    )
    _refused(target_first, observed_write("amend", START, valid_from=JAN, until=None, value="1.00"))


def test_a_write_disjoint_from_the_latest_but_overlapping_an_earlier_one_is_refused() -> None:
    admission = _admitted(
        observed_write("amendUntil", WHOLE, valid_from=MAR, until=JUN, acctNum="A1"),
        observed_write("amendUntil", WHOLE, valid_from=APR, until=AUG, acctNum="A2"),
        addressed_write(valid_from=SEP, until=OCT, value="150.00"),
    )
    _refused(admission, addressed_write(valid_from=JUL, until=SEP, value="1.00"))
    _refused(admission, observed_write("terminateUntil", WHOLE, valid_from=MAY, until=SEP))


@pytest.mark.parametrize("order", ["observed-first", "target-first"])
def test_a_target_starting_inside_an_observed_rectangle_must_state_its_revision(
    order: str,
) -> None:
    for tx_start, admitted in ((T0, True), (T1, False)):
        observed = observed_write("amendUntil", WHOLE, valid_from=FEB, until=APR, acctNum="O")
        target = addressed_write(valid_from=JUN, until=AUG, tx_start=tx_start, value="150.00")
        held, arriving = (observed, target) if order == "observed-first" else (target, observed)
        admission = _admitted(held)
        if admitted:
            _admit(admission, arriving)
        else:
            _refused(admission, arriving)


def test_a_shared_token_names_whatever_rectangle_holds_each_start() -> None:
    # The source observed only [January, June), so a caller's start for
    # September is not judged against that rectangle, whatever it states.
    for tx_start in (T0, T1):
        _admitted(
            observed_write("amendUntil", START, valid_from=FEB, until=APR, acctNum="O"),
            addressed_write(valid_from=SEP, until=OCT, tx_start=tx_start, value="1.00"),
        )


def test_a_write_an_insertion_authorized_never_shares_a_targets_window() -> None:
    # An insertion's write states no starting revision a caller's could agree
    # with, so the two cannot be one operation over one window.
    insertion = prepare_instruction(
        KeyedWriteInstruction(
            "insert", "Position", {"id": 1, "acctNum": "A", "value": "1.00"}, MAR
        ),
        write_preparation_of(POSITION),
        WIRE,
    )
    amendment = prepare_instruction(
        KeyedWriteInstruction("amendUntil", "Position", {"id": 1, "value": "2.00"}, MAR, SEP),
        write_preparation_of(POSITION),
        WIRE,
    )
    assert isinstance(insertion, PreparedKeyedInstruction)
    assert isinstance(amendment, PreparedKeyedInstruction)
    admission = _admitted(addressed_write(value="150.00"))
    identity = admission.admit_insert(
        admitted_write(insertion, None, OBJECT), insertion_advice=None
    )
    assert identity is not None
    _refused(admission, admitted_write(amendment, None, OBJECT, insertion=identity))


# --------------------------------------------------------------------------- #
# Only a write its insertion authorized joins a pending Bitemporal opening.   #
# --------------------------------------------------------------------------- #
def _position(
    mutation: KeyedMutation, valid_from: dt.datetime, until: dt.datetime | None, **members: object
) -> PreparedKeyedInstruction:
    prepared = prepare_instruction(
        KeyedWriteInstruction(mutation, "Position", {"id": 1, **members}, valid_from, until),
        write_preparation_of(POSITION),
        WIRE,
    )
    assert isinstance(prepared, PreparedKeyedInstruction)
    return prepared


def _pending_august_opening() -> tuple[
    WriteAdmission, SourceRegistry, KeyedInsert, InsertionIdentity
]:
    """An admission holding a pending insertion of Position 1 over
    [August, December), disjoint from the stored [January, June) a read
    observed, its source registry, and the identity buffering it issued."""
    insert = admitted_write(
        _position("insertUntil", AUG, DEC, acctNum="N", value="300.00"), None, OBJECT
    )
    registry = source_registry(POSITION)
    admission = _admitted(registry=registry)
    identity = admission.admit_insert(insert, insertion_advice=None)
    assert identity is not None
    return admission, registry, insert, identity


def _read_authorized(
    mutation: KeyedMutation, source: ReadEvidence
) -> LicensedWrite[StateObserved | UnversionedLocked]:
    members: dict[str, object] = {"value": "150.00"} if mutation == "amendUntil" else {}
    return admitted_write(_position(mutation, MAR, MAY, **members), START, OBJECT, source=source)


@pytest.mark.parametrize("mutation", ["amendUntil", "terminateUntil"])
def test_a_read_authorized_bitemporal_write_stays_apart_from_a_pending_opening(
    mutation: KeyedMutation,
) -> None:
    admission, _registry, insert, _identity = _pending_august_opening()
    source = ReadEvidence(ENTITY, OBJECT, ParticipationToken(), START)
    outcome = admit_licensed(admission, _read_authorized(mutation, source))
    assert outcome is BufferOutcome.BUFFERED
    opening, stored = admission.composed_writes()
    # The insertion's own coverage is untouched, and the read's change keeps
    # its own evidence as a write against the coverage that read observed.
    assert opening is insert
    assert not isinstance(stored, KeyedInsert | ComposedBitemporalOpening)
    assert (stored.kind, stored.object_key) == (
        "update" if mutation == "amendUntil" else "delete",
        OBJECT,
    )
    assert tuple(map(id, stored.source_evidence)) == (id(source),)


def _through_the_insertion(
    admission: WriteAdmission,
    identity: InsertionIdentity,
    mutation: KeyedMutation,
    until: dt.datetime | None,
    **members: object,
) -> BufferOutcome:
    write = admitted_write(
        _position(mutation, AUG, until, **members), None, OBJECT, insertion=identity
    )
    return admit_licensed(admission, write)


def test_a_write_through_the_insertion_after_a_read_composes_with_the_reads_write() -> None:
    # The object's latest pending write is the read's, so the write through
    # the insertion joins it there, after the insert it must follow, rather
    # than the opening ahead of the read's write.
    admission, _registry, insert, identity = _pending_august_opening()
    source = ReadEvidence(ENTITY, OBJECT, ParticipationToken(), START)
    _admit(admission, _read_authorized("amendUntil", source))
    _through_the_insertion(admission, identity, "amendUntil", SEP, value="350.00")
    opening, stored = admission.composed_writes()
    assert opening is insert
    assert isinstance(stored, ComposedTemporalWrite)
    assert [intent.write_intent.kind for intent in stored.intents] == ["assignment"] * 2
    assert is_licensed_by(stored.intents[-1], InsertionAuthorized)
    assert tuple(map(id, stored.source_evidence)) == (id(source),)


def test_cancelling_an_opening_leaves_a_read_authorized_write_beside_it_standing() -> None:
    admission, registry, _insert, identity = _pending_august_opening()
    outcome = _through_the_insertion(admission, identity, "terminate", None)
    assert outcome is BufferOutcome.CANCELLED_PENDING_INSERT
    source = ReadEvidence(ENTITY, OBJECT, ParticipationToken(), START)
    _admit(admission, _read_authorized("amendUntil", source))
    (stored,) = admission.composed_writes()
    assert tuple(map(id, stored.source_evidence)) == (id(source),)
    assert registry.insertion_anchor(identity) is NO_INSERTION_AUTHORITY


def test_a_destruction_through_the_insertion_after_a_read_ends_the_opening_once_it_runs() -> None:
    # The destruction joins the read's write after the insert, so the insert
    # still runs, and the insertion's authority ends when the destruction
    # removes what it opened.
    admission, registry, insert, identity = _pending_august_opening()
    source = ReadEvidence(ENTITY, OBJECT, ParticipationToken(), START)
    _admit(admission, _read_authorized("amendUntil", source))
    outcome = _through_the_insertion(admission, identity, "terminate", None)
    assert outcome is BufferOutcome.BUFFERED
    opening, stored = admission.composed_writes()
    assert opening is insert
    assert isinstance(stored, ComposedTemporalWrite)
    assert stored.intents[-1].write_intent.kind == "destructive"
    assert registry.insertion_anchor(identity) is not NO_INSERTION_AUTHORITY


def _balance_insert() -> KeyedInsert:
    prepared = prepare_instruction(
        KeyedWriteInstruction("insert", "Balance", {"id": 1, "acctNum": "N", "value": "5.00"}),
        write_preparation_of(_BALANCE),
        WIRE,
    )
    assert isinstance(prepared, PreparedKeyedInstruction)
    return admitted_write(prepared, None, _BALANCE_OBJECT)


def _balance_observed(mutation: KeyedMutation) -> LicensedWrite[StateObserved | UnversionedLocked]:
    members: dict[str, object] = {"value": "7.00"} if mutation == "amend" else {}
    prepared = prepare_instruction(
        KeyedWriteInstruction(mutation, "Balance", {"id": 1, **members}),
        write_preparation_of(_BALANCE),
        WIRE,
    )
    assert isinstance(prepared, PreparedKeyedInstruction)
    row = PredecessorRow(
        members={
            "id": 1,
            "acctNum": "A",
            "value": Decimal("1.00"),
            "txStart": T0,
            "txEnd": INFINITY,
        }
    )
    shape = temporal_read.temporal_facet_of(_BALANCE).shape(_BALANCE_OBJECT.entity)
    assert shape is not None
    state = TemporalObjectStateKey(_BALANCE_OBJECT, temporal_read.milestone_edge(shape, row, None))
    observation = RetainedObservation(state, TemporalObservation(predecessor=row), None)
    return admitted_write(
        prepared,
        observation,
        _BALANCE_OBJECT,
        source=ReadEvidence(
            _BALANCE_OBJECT.entity, _BALANCE_OBJECT, ParticipationToken(), observation
        ),
    )


def _account_observed_delete(
    account_id: int, version: int
) -> LicensedWrite[StateObserved | UnversionedLocked]:
    prepared = prepare_instruction(
        KeyedWriteInstruction("delete", "Account", {"id": account_id}),
        write_preparation_of(_ACCOUNT),
        WIRE,
    )
    assert isinstance(prepared, PreparedKeyedInstruction)
    state = VersionedObjectStateKey(_account(account_id), version)
    return admitted_write(
        prepared, RetainedObservation(state, VersionObservation(version), None), state.object
    )


@pytest.mark.parametrize(
    ("meta", "insert", "write"),
    [
        (_ACCOUNT, lambda: _account_insert(9), lambda: _account_observed(9, 3)),
        (_ACCOUNT, lambda: _account_insert(9), lambda: _account_observed_delete(9, 3)),
        (_BALANCE, _balance_insert, lambda: _balance_observed("amend")),
        (_BALANCE, _balance_insert, lambda: _balance_observed("terminate")),
    ],
    ids=[
        "non-temporal-amendment",
        "non-temporal-deletion",
        "transaction-time-only-amendment",
        "transaction-time-only-termination",
    ],
)
def test_a_read_authorized_write_beside_a_pending_insert_is_refused_and_changes_nothing(
    meta: Metamodel,
    insert: Callable[[], KeyedInsert],
    write: Callable[[], LicensedWrite[StateObserved | UnversionedLocked]],
) -> None:
    opening = insert()
    admission = _admitted(opening, meta=meta)
    _refused(admission, write())
    assert admission.composed_writes() == (opening,)


def test_a_read_authorized_write_is_refused_only_while_an_insert_of_its_key_is_pending() -> None:
    admission = _admitted(meta=_ACCOUNT)
    nine = admission.admit_insert(_account_insert(9), insertion_advice=None)
    _refused(admission, _account_observed(9, 3))
    admission.admit_insert(_account_insert(10), insertion_advice=None)
    _refused(admission, _account_observed(10, 3))
    _admit(admission, _account_delete_through(nine))
    _admit(admission, _account_observed(9, 3))
    _refused(admission, _account_observed(10, 3))


def test_each_observed_state_of_one_object_combines_only_with_its_own_writes() -> None:
    first, second, third = (_account_observed(1, version) for version in (2, 3, 4))
    admission = _admitted(first, second, third, _account_observed(1, 4), meta=_ACCOUNT)
    written = admission.composed_writes()
    assert len(written) == 3
    assert [write.claim_scope for write in written if isinstance(write, LicensedWrite)] == [
        write.claim_scope for write in (first, second, third)
    ]


def test_a_target_beside_writes_of_other_states_of_its_object_is_refused() -> None:
    several = _admitted(_account_observed(1, 2), _account_observed(1, 3), meta=_ACCOUNT)
    _refused(several, _account_target(1, 3))
    other = _admitted(_account_target(1, 3), meta=_ACCOUNT)
    _refused(other, _account_observed(1, 4))
    _refused(other, _account_target(1, 4))


def _account_read(
    account_id: int, version: int, mutation: KeyedMutation = "amend"
) -> tuple[LicensedWrite[StateObserved | UnversionedLocked], ReadEvidence]:
    members: dict[str, object] = {"owner": "Bo"} if mutation == "amend" else {}
    prepared = prepare_instruction(
        KeyedWriteInstruction(mutation, "Account", {"id": account_id, **members}),
        write_preparation_of(_ACCOUNT),
        WIRE,
    )
    assert isinstance(prepared, PreparedKeyedInstruction)
    state = VersionedObjectStateKey(_account(account_id), version)
    observed = RetainedObservation(state, VersionObservation(version), None)
    source = ReadEvidence(_ACCOUNT_ENTITY, state.object, ParticipationToken(), observed)
    return admitted_write(prepared, observed, state.object, source=source), source


@pytest.mark.parametrize(
    ("first", "second", "survivor", "mutation"),
    [
        ("read", "condition", VersionConditioned, "amend"),
        ("condition", "read", VersionConditioned, "amend"),
        ("read", "conditioned-destruction", VersionConditioned, "delete"),
        ("condition", "read-destruction", VersionConditioned, "delete"),
        ("insertion", "read", StateObserved, "amend"),
        ("read", "insertion", StateObserved, "amend"),
    ],
)
def test_one_scopes_writes_merge_into_the_highest_ranked_licence_keeping_the_reads_source(
    first: str, second: str, survivor: type[WriteAuthority], mutation: str
) -> None:
    # A caller's condition outranks a read, and a read outranks an insertion,
    # whichever arrives first and even where a destruction supersedes it; the
    # survivor keeps the read's evidence by identity.
    admission = _admitted(meta=_ACCOUNT)
    # Only a stored insertion's write claims the state a read observed; a
    # caller's condition never describes an object this attempt inserted.
    identity = None
    if "insertion" in (first, second):
        identity = admission.admit_insert(_account_insert(9), insertion_advice=None)
        admission.drain_planned()
    sources: list[ReadEvidence] = []

    def write(kind: str) -> LicensedWrite[WriteAuthority]:
        if kind == "condition":
            return _account_target(9, 1)
        if kind == "conditioned-destruction":
            return _account_target(9, 1, "delete")
        if kind == "insertion":
            assert identity is not None
            return _amended_through(identity, 9)
        read, source = _account_read(9, 1, "delete" if kind == "read-destruction" else "amend")
        sources.append(source)
        return read

    _admit(admission, write(first), write(second))
    (merged,) = admission.composed_writes()
    assert isinstance(merged, LicensedWrite)
    assert type(merged.authority) is survivor
    assert merged.instruction.mutation == mutation
    assert [id(evidence) for evidence in merged.source_evidence] == [id(held) for held in sources]


def test_writes_of_one_insertion_at_one_scope_keep_its_licence_and_no_evidence() -> None:
    admission = _admitted(meta=_ACCOUNT)
    identity = admission.admit_insert(_account_insert(9), insertion_advice=None)
    admission.drain_planned()
    earlier, later = _amended_through(identity, 9), _amended_through(identity, 9)
    _admit(admission, earlier, later)
    (merged,) = admission.composed_writes()
    assert is_licensed_by(merged, InsertionAuthorized)
    assert merged.authority.identity is identity
    assert merged.source_evidence == ()


# --------------------------------------------------------------------------- #
# A temporal object's writes compose from the first; an initial observed run   #
# of one observation over one window keeps one intent.                         #
# --------------------------------------------------------------------------- #
def _sourced(
    mutation: KeyedMutation,
    evidence: RetainedObservation,
    source: ReadEvidence,
    *,
    valid_from: dt.datetime = MAR,
    until: dt.datetime | None = SEP,
    **members: object,
) -> LicensedWrite[StateObserved | UnversionedLocked]:
    write = observed_write(mutation, evidence, valid_from=valid_from, until=until, **members)
    return admitted_write(write.instruction, evidence, write.object_key, source=source)


_PARTICIPATION = ParticipationToken()


def _another_position_observed() -> LicensedWrite[StateObserved]:
    """An observed write of Position 2, authored between Position 1's."""
    other = ObjectKey(ENTITY, (("id", 2),))
    observed = RetainedObservation(
        dataclasses.replace(START.key, object=other), START.evidence, None
    )
    prepared = prepare_instruction(
        KeyedWriteInstruction("amendUntil", "Position", {"id": 2, "value": "1.00"}, MAR, SEP),
        write_preparation_of(POSITION),
        WIRE,
    )
    item = admitted_write(prepared, observed, other)
    assert is_licensed_by(item, StateObserved)
    return item


def _evidence(observation: RetainedObservation) -> ReadEvidence:
    return ReadEvidence(ENTITY, OBJECT, _PARTICIPATION, observation)


def _composition(admission: WriteAdmission) -> TemporalCoverageWrite:
    """Position 1's pending writes against its stored coverage: one alone, or
    their composition."""
    (pending,) = (
        write
        for write in admission.composed_writes()
        if (
            isinstance(write, ComposedTemporalWrite)
            or is_licensed_by(write, StateObserved)
            or is_licensed_by(write, InsertionAuthorized)
            or is_licensed_by(write, TxStartConditioned)
        )
        and write.object_key == OBJECT
    )
    return pending


def _observed_intents(composed: TemporalCoverageWrite) -> list[TemporalIntent[StateObserved]]:
    intents = [intent for intent in composed.intents if is_licensed_by(intent, StateObserved)]
    assert len(intents) == len(composed.intents)
    return intents


def test_a_first_observed_write_stays_alone_and_answers_its_one_intent() -> None:
    source = _evidence(START)
    write = _sourced("amendUntil", START, source, value="150.00")
    admission = _admitted(write)
    composed = _composition(admission)
    assert composed is write
    assert composed.object_key == OBJECT
    (intent,) = _observed_intents(composed)
    assert intent.write_intent == WriteIntent("assignment", TimeInterval(MAR, SEP))
    assert intent.authority is write.authority
    assert intent.authority.retained_observation is START
    assert len(intent.authority.source_evidence) == 1
    assert intent.authority.source_evidence[0] is source
    (segment,) = composed.transform.segments
    assert segment.assigned is not None
    assert named_members(segment.assigned) == {"value": Decimal("150.00")}


def test_a_first_target_write_stays_alone_and_answers_its_caller_condition() -> None:
    composed = _composition(_admitted(addressed_write(until=None, value="150.00")))
    assert is_licensed_by(composed, TxStartConditioned)
    assert composed.intents == (
        TemporalIntent(
            WriteIntent("assignment", TimeInterval(MAR, INFINITY)),
            TxStartConditioned(TemporalObjectStateKey(OBJECT, Edge(tx_time=T0, valid_time=MAR))),
        ),
    )
    assert composed.source_evidence == ()


def test_a_first_write_a_flushed_insertion_authorized_stays_alone_with_its_anchor() -> None:
    registry = source_registry(POSITION)
    admission = _admitted(registry=registry)
    identity = admission.admit_insert(
        admitted_write(_position("insert", FEB, None, acctNum="A", value="100.00"), None, OBJECT),
        insertion_advice=None,
    )
    admission.drain_planned()
    registry.complete_write(
        WriteEffects(
            opened=Openings(continued=(TemporalRowCoordinates(ENTITY, (1,), OPEN_BITEMPORAL_ENDS),))
        ),
    )
    assert identity is not None
    _admit(
        admission,
        admitted_write(
            _position("amendUntil", FEB, JUN, value="150.00"), None, OBJECT, insertion=identity
        ),
    )
    composed = _composition(admission)
    assert is_licensed_by(composed, InsertionAuthorized)
    assert composed.intents == (
        TemporalIntent(WriteIntent("assignment", TimeInterval(FEB, JUN)), composed.authority),
    )
    assert composed.source_evidence == ()


@pytest.mark.parametrize("kind", ["observed-amendment", "observed-termination", "target"])
def test_a_lone_write_answers_what_its_one_intent_composition_holds(kind: str) -> None:
    # A repeat of the same write composes the two into one intent, which a
    # write still alone answers identically.
    source = _evidence(START)

    def write() -> AdmittedWrite:
        if kind == "target":
            return addressed_write(value="150.00")
        if kind == "observed-amendment":
            return _sourced("amendUntil", START, source, value="150.00")
        return _sourced("terminateUntil", START, source)

    alone = _composition(_admitted(write()))
    composed = _composition(_admitted(write(), write()))
    assert not isinstance(alone, ComposedTemporalWrite)
    assert isinstance(composed, ComposedTemporalWrite)
    assert alone.intents == composed.intents
    assert alone.transform == composed.transform
    assert (alone.target, alone.object_key, alone.kind) == (
        composed.target,
        composed.object_key,
        composed.kind,
    )
    assert [id(evidence) for evidence in alone.source_evidence] == [
        id(evidence) for evidence in composed.source_evidence
    ]


def test_a_second_write_composes_in_the_first_writes_place_keeping_its_authority() -> None:
    state = START.key
    assert isinstance(state, TemporalObjectStateKey)
    held = RetainedStartingRow(state, 0, (), None)

    def retaining[A: CallerConditioned](item: LicensedWrite[A], /) -> LicensedWrite[A]:
        authority = item.authority
        assert isinstance(authority, TxStartConditioned)
        return dataclasses.replace(
            item, authority=dataclasses.replace(authority, starting_row=held)
        )

    source = _evidence(LATER)
    admission = _admitted()
    admission.admit_target(
        addressed_write(until=JUN, value="150.00"), hold_stated_revision=retaining
    )
    _admit(
        admission,
        _another_position_observed(),
        _sourced("amendUntil", LATER, source, valid_from=JUN, until=SEP, value="175.00"),
    )
    composed, other = admission.composed_writes()
    assert isinstance(composed, ComposedTemporalWrite)
    assert is_licensed_by(other, StateObserved)
    targeted, observed = composed.intents
    assert is_licensed_by(targeted, TxStartConditioned) and targeted.authority.starting_row is held
    assert is_licensed_by(observed, StateObserved)
    assert observed.authority.retained_observation is LATER
    assert len(composed.source_evidence) == 1 and composed.source_evidence[0] is source


def test_repeated_assignments_of_one_observation_and_window_keep_one_intent_in_place() -> None:
    source = _evidence(START)
    admission = _admitted(
        _sourced("amendUntil", START, source, value="150.00"),
        _another_position_observed(),
        _sourced("amendUntil", START, source, value="175.00"),
        _sourced("amendUntil", START, source, acctNum="B"),
    )
    composed, other = admission.composed_writes()
    assert isinstance(composed, ComposedTemporalWrite)
    assert is_licensed_by(other, StateObserved)
    (intent,) = _observed_intents(composed)
    assert intent.write_intent == WriteIntent("assignment", TimeInterval(MAR, SEP))
    assert len(intent.authority.source_evidence) == 1
    assert intent.authority.source_evidence[0] is source
    (segment,) = composed.transform.segments
    assert segment.assigned is not None
    assert named_members(segment.assigned) == {"value": Decimal("175.00"), "acctNum": "B"}


def test_a_destruction_superseding_an_observed_run_keeps_its_place_before_unrelated_writes() -> (
    None
):
    earlier, later = _evidence(START), _evidence(START)
    assert earlier == later and earlier is not later
    admission = _admitted(
        _sourced("amendUntil", START, earlier, value="150.00"),
        _another_position_observed(),
        _sourced("terminateUntil", START, later),
    )
    composed, other = admission.composed_writes()
    assert is_licensed_by(other, StateObserved)
    assert isinstance(composed, ComposedTemporalWrite)
    assert composed.kind == "delete"
    (intent,) = _observed_intents(composed)
    assert intent.write_intent == WriteIntent("destructive", TimeInterval(MAR, SEP))
    assert intent.authority.retained_observation is START
    # Every source survives by identity, first authored first.
    assert [id(evidence) for evidence in composed.source_evidence] == [id(earlier), id(later)]
    # A later write of the object meets the composition.
    _refused(admission, _sourced("amendUntil", START, later, value="1.00"))


def test_a_repeated_destruction_of_an_observed_run_stays_where_it_is() -> None:
    first, again = _evidence(START), _evidence(START)
    admission = _admitted(
        _sourced("terminateUntil", START, first),
        _another_position_observed(),
        _sourced("terminateUntil", START, again),
    )
    composed, other = admission.composed_writes()
    assert isinstance(composed, ComposedTemporalWrite)
    assert is_licensed_by(other, StateObserved)
    (intent,) = _observed_intents(composed)
    assert intent.write_intent.kind == "destructive"
    assert [id(evidence) for evidence in intent.authority.source_evidence] == [
        id(first),
        id(again),
    ]


def test_an_assignment_after_an_observed_runs_destruction_is_refused() -> None:
    source = _evidence(START)
    admission = _admitted(_sourced("terminateUntil", START, source))
    _refused(admission, _sourced("amendUntil", START, source, value="1.00"))
    (intent,) = _observed_intents(_composition(admission))
    assert intent.write_intent.kind == "destructive"


@pytest.mark.parametrize(
    ("observation", "valid_from", "until"),
    [
        (retained(rectangle(JAN, JUN, "100.00")), MAR, SEP),
        (START, MAR, JUN),
    ],
    ids=["equal-but-distinct-observation", "other-window"],
)
def test_an_observed_write_of_another_observation_or_window_composes_beside_the_run(
    observation: RetainedObservation, valid_from: dt.datetime, until: dt.datetime
) -> None:
    source = _evidence(START)
    admission = _admitted(
        _sourced("amendUntil", START, source, value="150.00"),
        _sourced(
            "amendUntil", observation, source, valid_from=valid_from, until=until, value="175.00"
        ),
    )
    held, arriving = _observed_intents(_composition(admission))
    assert held.authority.retained_observation is START
    assert arriving.authority.retained_observation is observation
    assert arriving.write_intent.valid_time_window == TimeInterval(valid_from, until)


def test_a_general_composition_keeps_every_later_observed_intent() -> None:
    source = _evidence(START)
    admission = _admitted(
        _sourced("amendUntil", START, source, value="150.00"),
        _sourced("amendUntil", LATER, _evidence(LATER), valid_from=JUN, until=SEP, value="2.00"),
        _sourced("amendUntil", START, source, value="175.00"),
    )
    intents = _observed_intents(_composition(admission))
    assert [intent.authority.retained_observation for intent in intents] == [START, LATER, START]


def test_every_composed_intent_holds_its_own_writes_authority_and_equal_ones_stay_apart() -> None:
    first, later, again = _evidence(START), _evidence(LATER), _evidence(START)
    writes = (
        _sourced("amendUntil", START, first, value="150.00"),
        _sourced("amendUntil", LATER, later, valid_from=JUN, until=SEP, value="2.00"),
        _sourced("amendUntil", START, again, value="175.00"),
        addressed_write(valid_from=JAN, until=FEB, tx_start=T0, value="1.00"),
    )
    composed = _composition(_admitted(*writes))
    assert isinstance(composed, ComposedTemporalWrite)
    assert [id(intent.authority) for intent in composed.intents] == [
        id(write.authority) for write in writes
    ]
    # Only an identical caller's condition dedupes: equal observed intents
    # each keep their own source.
    assert composed.intents[0] == composed.intents[2]
    assert [id(evidence) for evidence in composed.source_evidence] == [
        id(first),
        id(later),
        id(again),
    ]


def test_equal_writes_an_insertion_authorized_compose_into_an_intent_each() -> None:
    registry = source_registry(POSITION)
    admission = _admitted(registry=registry)
    identity = admission.admit_insert(
        admitted_write(_position("insert", FEB, None, acctNum="A", value="100.00"), None, OBJECT),
        insertion_advice=None,
    )
    admission.drain_planned()
    registry.complete_write(
        WriteEffects(
            opened=Openings(continued=(TemporalRowCoordinates(ENTITY, (1,), OPEN_BITEMPORAL_ENDS),))
        ),
    )
    assert identity is not None
    for value in ("150.00", "175.00"):
        _admit(
            admission,
            admitted_write(
                _position("amendUntil", FEB, JUN, value=value), None, OBJECT, insertion=identity
            ),
        )
    composed = _composition(admission)
    assert isinstance(composed, ComposedTemporalWrite)
    held, arriving = composed.intents
    assert held == arriving
    assert is_licensed_by(arriving, InsertionAuthorized)
    assert arriving.authority.identity is identity


def test_a_condition_held_after_an_earlier_write_keeps_the_starting_row_it_read() -> None:
    state = START.key
    assert isinstance(state, TemporalObjectStateKey)
    row = RetainedStartingRow(state, 0, (), None)
    held: list[LicensedWrite[CallerConditioned]] = []

    def retaining[A: CallerConditioned](item: LicensedWrite[A], /) -> LicensedWrite[A]:
        authority = item.authority
        assert isinstance(authority, TxStartConditioned)
        refined = dataclasses.replace(
            item, authority=dataclasses.replace(authority, starting_row=row)
        )
        held.append(refined)
        return refined

    admission = _admitted(
        _sourced("amendUntil", LATER, _evidence(LATER), valid_from=JUN, until=SEP, value="175.00")
    )
    admission.admit_target(
        addressed_write(until=JUN, value="150.00"), hold_stated_revision=retaining
    )
    (refined,) = held
    composed = _composition(admission)
    assert isinstance(composed, ComposedTemporalWrite)
    _, condition = composed.intents
    assert is_licensed_by(condition, TxStartConditioned)
    assert condition.authority is refined.authority and condition.authority.starting_row is row


@pytest.mark.parametrize(
    ("valid_from", "until", "admitted"),
    [(MAR, SEP, False), (JAN, FEB, True)],
    ids=["same-window", "disjoint-window"],
)
def test_a_write_holding_no_temporal_observation_states_no_start_beside_a_target(
    valid_from: dt.datetime, until: dt.datetime, admitted: bool
) -> None:
    # Planning refuses such a write; admission only finds that it states no
    # start a caller's condition could agree with, and no rectangle to
    # disagree with one over another window.
    write = observed_write("amendUntil", START, valid_from=valid_from, until=until, value="1.00")
    unobserved = RetainedObservation(
        VersionedObjectStateKey(OBJECT, 1), VersionObservation(observed_version=1), None
    )
    unclosable = admitted_write(write.instruction, unobserved, OBJECT)
    admission = _admitted(addressed_write(value="150.00"))
    if not admitted:
        _refused(admission, unclosable)
        return
    _admit(admission, unclosable)
    assert len(_composition(admission).intents) == 2


if TYPE_CHECKING:
    from parallax.core._execution._unit_work.uow import UnitOfWork
    from parallax.core._execution._unit_work.write_items import RevisionCondition, SourceBacked

    def _static_admission_contract(  # pyright: ignore[reportUnusedFunction] - static contract probe
        uow: UnitOfWork,
        admission: WriteAdmission,
        hold: HoldStatedRevision,
        sourced: LicensedWrite[SourceBacked],
        observed: LicensedWrite[StateObserved],
        conditioned: LicensedWrite[CallerConditioned],
        versioned: LicensedWrite[VersionConditioned],
        targeted: LicensedWrite[TxStartConditioned],
    ) -> None:
        buffered: BufferOutcome = uow.buffer(sourced)
        admitted: BufferOutcome = admission.admit(observed)
        del buffered, admitted
        admission.admit_target(conditioned, hold_stated_revision=hold)
        admission.admit_target(conditioned, hold_stated_revision=None)
        held_version: LicensedWrite[VersionConditioned] = hold(versioned)
        held_start: LicensedWrite[TxStartConditioned] = hold(targeted)
        version_condition: RevisionCondition = versioned.authority
        start_condition: RevisionCondition = targeted.authority
        del held_version, held_start, version_condition, start_condition
        uow.buffer(versioned)  # pyright: ignore[reportArgumentType] - a caller's condition is buffered only as a target write
        uow.buffer(targeted)  # pyright: ignore[reportArgumentType] - a caller's condition is buffered only as a target write
        admission.admit(versioned)  # pyright: ignore[reportArgumentType] - a caller's condition is admitted only as a target write
        admission.admit(targeted)  # pyright: ignore[reportArgumentType] - a caller's condition is admitted only as a target write
        admission.admit_target(observed, hold_stated_revision=None)  # pyright: ignore[reportArgumentType] - a source's licence states no revision
        crossed: LicensedWrite[TxStartConditioned] = hold(versioned)  # pyright: ignore[reportAssignmentType] - holding keeps the write's own condition
        del crossed
