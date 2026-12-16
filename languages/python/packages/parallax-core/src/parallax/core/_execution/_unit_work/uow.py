from __future__ import annotations

import datetime as dt
from collections.abc import Callable
from dataclasses import dataclass, replace
from types import TracebackType
from typing import Literal, Protocol, cast

from parallax.core._execution._unit_work._write_ownership import KeyedWriteRefusalAdvice
from parallax.core._execution._unit_work.acquisition_spans import AcquisitionSpan, write_groups
from parallax.core._execution._unit_work.admission import BufferOutcome, WriteAdmission
from parallax.core._execution._unit_work.clock import Clock, TransactionInstant
from parallax.core._execution._unit_work.effects import cardinality_corruption
from parallax.core._execution._unit_work.evidence import InsertionIdentity
from parallax.core._execution._unit_work.flush_facts import NO_CONTINUATION, FlushContinuation
from parallax.core._execution._unit_work.instructions import (
    AMEND_MUTATIONS,
    ASSIGNMENT_MUTATIONS,
)
from parallax.core._execution._unit_work.lifetime import AttemptLifetime
from parallax.core._execution._unit_work.preparation import (
    PreparedPredicateInstruction,
    PreparedTargetInstruction,
)
from parallax.core._execution._unit_work.row_acquisition import (
    AcquireRows,
    RetainedStartingRow,
    TargetReadRequest,
    consume_target,
)
from parallax.core._execution._unit_work.source_registry import SourceRegistry
from parallax.core._execution._unit_work.strategy import ActorIdentity, AuditDecoration
from parallax.core._execution._unit_work.write_items import (
    CallerConditioned,
    KeyedInsert,
    LicensedWrite,
    Revision,
    RevisionCondition,
    SourceBacked,
    TxStartConditioned,
    target_write,
)
from parallax.core._execution._unit_work.write_plan import SettledWrite, WriteGroup, WritePlan
from parallax.core._execution._unit_work.write_planner import WritePlanner, WritePlanningRequest
from parallax.core._execution._unit_work.write_runner import (
    ExecuteCountedStep,
    ExecuteWriteSteps,
    _GroupRowCapture,  # pyright: ignore[reportPrivateUsage] - the flush's own capture support
)
from parallax.core.internal import concurrency, inheritance, temporal_read
from parallax.core.internal.base import normalize_instant
from parallax.core.internal.concurrency import ConcurrencyPreference
from parallax.core.internal.inheritance import InheritanceEntityView
from parallax.core.internal.metamodel import CompiledEntity, Metamodel
from parallax.core.internal.planned_step.keys import (
    TemporalObjectStateKey,
    VersionedObjectStateKey,
)
from parallax.core.internal.planned_step.observe import PredecessorRow
from parallax.core.internal.planned_step.steps import KeyTarget
from parallax.core.internal.planned_step.write_effects import (
    CurrentRowOutput,
    TemporalWriteOwnership,
)
from parallax.core.internal.temporal_read import (
    Bitemporal,
    TransactionTimeOnly,
    milestone_edge,
)

__all__ = [
    "AttemptLifetime",
    "BufferOutcome",
    "FlushTrigger",
    "OpenFlush",
    "TransactionSettings",
    "UnitOfWork",
]

type FlushTrigger = Literal["read_dependency", "predicate_write", "pre_commit"]
"""The CLOSED set of reasons a unit of work flushes.

``read_dependency`` is the flush :meth:`UnitOfWork.read` forces out so a
dependent read observes it; ``predicate_write`` is the flush a
predicate-selected write executes in, after everything buffered before it
(:meth:`UnitOfWork.execute_predicate`); ``pre_commit`` is the boundary-owned
final flush the transaction attempt runs once its callback has returned. There
is no size-based, periodic, or caller-invoked further trigger, which is what
lets an observer state which of the three produced a flush instead of guessing
from position.

``pre_commit`` is named for WHEN it runs rather than for what it does,
because "finalization" already names what planning does on every flush of any
trigger.
"""


class FlushScope(Protocol):
    """The composition-layer scope one flush runs inside.

    Left however the flush leaves — a planning refusal, a failed statement, a
    shortfall the enforcer raised, or success — so a composition layer that
    observes the transaction can never be told a flush began and not told how it
    ended.
    """

    def __enter__(self) -> object: ...

    def __exit__(
        self,
        _exc_type: type[BaseException] | None,
        exc: BaseException | None,
        _traceback: TracebackType | None,
        /,
    ) -> None: ...


class OpenFlush(Protocol):
    """The composition-layer opener a flush announces itself to.

    Called once per flush that has something to flush — buffered writes, or a
    predicate-selected write's own statement — BEFORE the buffered writes are
    planned and therefore before any statement exists, and the scope it
    answers spans planning as well as execution. A flush that fails in
    planning is therefore inside the scope and never executes a step, which
    is the whole distinction this exists to make available: an observer can tell
    a flush that failed before it ran anything from work that is not a flush at
    all. Optional, because the shell itself needs nothing from it.
    """

    def __call__(self, trigger: FlushTrigger, /) -> FlushScope: ...


@dataclass(frozen=True, slots=True)
class TransactionSettings:
    """A unit of work's fixed Concurrency Preference, and what its database's
    write counts report.

    The default is `optimistic`: a preference, not a uniform strategy — each
    Entity's own family decides whether it yields Optimistic or the mandatory
    Locking fallback (`m-concurrency`). ``counts_unchanged_rows`` is the
    connection's dialect fact
    every flush plans with
    (:class:`~parallax.core._execution._unit_work.write_planner.WritePlanningRequest`).
    """

    preference: ConcurrencyPreference = "optimistic"
    counts_unchanged_rows: bool = False


class UnitOfWork:
    """The buffering, observing, flushing coordinator of one writable
    transaction attempt's work (m-unit-work).

    It is not the transaction: the attempt owns the native transaction and its
    lifetime, and hands this the lifetime to consult and doom rather than a
    state of its own. The attempt drives it with :meth:`buffer`,
    :meth:`buffer_insert`, :meth:`buffer_target`, :meth:`execute_predicate`,
    and :meth:`read`, asking its :attr:`source_registry` what a keyed write's
    source licenses here, flushes it once more before commit, and has it
    :meth:`discard` its state when the attempt does not commit. Its reads
    file their evidence into that same registry.

    Every row a write reads — a target's starting state, a
    deferred range's coverage — is read through ``acquire_rows`` and consumed
    into evidence while the read's resources are live.
    """

    __slots__ = (
        "_actor_identity",
        "_admission",
        "_lifetime",
        "_planner",
        "_transaction_instant",
        "_versioning",
        "acquire_rows",
        "clock",
        "execute_counted_step",
        "execute_write_steps",
        "flush_opening",
        "meta",
        "settings",
        "source_registry",
    )

    def __init__(
        self,
        *,
        settings: TransactionSettings,
        lifetime: AttemptLifetime,
        clock: Clock,
        meta: Metamodel,
        execute_write_steps: ExecuteWriteSteps,
        execute_counted_step: ExecuteCountedStep,
        acquire_rows: AcquireRows,
        planner: WritePlanner,
        actor_identity: ActorIdentity,
        flush_opening: OpenFlush | None = None,
    ) -> None:
        self.settings = settings
        self._lifetime = lifetime
        self.clock = clock
        self.meta = meta
        self.execute_write_steps = execute_write_steps
        self.execute_counted_step = execute_counted_step
        self.acquire_rows = acquire_rows
        self.flush_opening = flush_opening
        # The injected Write Planner (`m-unit-work`'s single finalization
        # authority) — constructed once per accepted Metamodel by the
        # execution's model preparation (`parallax.core.internal.execution.prepare_model`),
        # which alone wires the batching and audit policies the planner reaches
        # only through its strategy ports. Production and the conformance
        # engine both drive writes through this SAME shell.
        self._planner = planner
        # The Actor Identity execution orchestration supplies for every flush
        # this attempt plans. A forced flush reuses it unchanged; a retry attempt
        # receives its own new `UnitOfWork` and therefore its own copy.
        self._actor_identity = actor_identity
        self._versioning = concurrency.concurrency_facet_of(meta)
        # The attempt's one registry of what its sources and insertions
        # still authorize, which its reads, keyed ingress, buffering, and
        # completion all consult. It holds nothing of this shell.
        self.source_registry = SourceRegistry(
            meta,
            lifetime=lifetime,
            preference=settings.preference,
        )
        # The accepted writes, composed as each is admitted, each carrying the
        # claims its verbs resolved for it and the evidence of the sources it
        # was admitted through — the strong reference that keeps that evidence
        # alive after its source value is released.
        self._admission = WriteAdmission(
            meta, registry=self.source_registry, order=planner.order_rules
        )
        # One attempt, one lazy instant: constructing it reads no clock, and
        # every flush this scope plans carries the SAME holder, so all
        # timestamp-requiring work in the attempt shares one captured value
        # while work that needs none never captures at all.
        self._transaction_instant = TransactionInstant(clock)

    def buffer(self, item: LicensedWrite[SourceBacked]) -> BufferOutcome:
        """Admit ``item``, a write of existing state a source licensed, and
        buffer it for flush at the unit-of-work boundary — all of it, or
        nothing
        (:meth:`~parallax.core._execution._unit_work.admission.WriteAdmission.admit`).

        The claim is read off the admitted write itself
        (:func:`~parallax.core._execution._unit_work.write_items.admitted_write`): a
        retained observation claims the state it observed, and a write of an
        unversioned object claims the object it writes (`m-unit-work`
        "Observed-State Coalescing"). An arriving
        keyed intent the held claim cannot absorb is refused with
        ``write-evidence-already-claimed``, and
        the pending writes, their claims, and the pending inserts are left as
        they were.

        An admitted write built from a read's evidence brings it along, so the buffer
        is what keeps a write's evidence alive once the caller releases the
        source value it came from.

        A write an insertion authorized
        (:class:`~parallax.core._execution._unit_work.write_items.InsertionAuthorized`) is
        admitted only while that authority stands, and a write leaving nothing
        of what a still-unflushed insertion opened ends it.

        The outcome reports the pending-insert transition buffering made: a
        destructive write that leaves nothing of an object's still-unflushed
        insert, and reaches no stored coverage past it, cancels that pair —
        recognized when the pair is complete rather than when it is planned.
        """
        self._ensure_open()
        return self._admission.admit(item)

    def buffer_insert(
        self, insert: KeyedInsert, *, insertion_advice: KeyedWriteRefusalAdvice | None
    ) -> InsertionIdentity:
        """Admit ``insert`` and buffer it — all of it, or nothing — answering
        the identity of the insertion it opens, which a source the insertion
        was stated through carries from then on
        (:meth:`~parallax.core._execution._unit_work.admission.WriteAdmission.admit_insert`).

        An insert of an object whose admitted insertion still stands is refused
        with ``write-value-already-stored`` and the advice that insertion's opener
        supplied, and ``insertion_advice`` is kept for a repeat of this one.
        """
        self._ensure_open()
        return self._admission.admit_insert(insert, insertion_advice=insertion_advice)

    def execute_predicate(self, prepared: PreparedPredicateInstruction) -> int:
        """Execute a prepared predicate-selected write now, as one readless
        statement (`m-predicate-write` "Predicate-selected readless forms"), and
        answer the affected-row count its driver reported: preparation has
        refused every target that needs an observation.

        An amendment that assigns no member is the empty write, and so is a
        replacement of an Entity whose only writable member is its key: having
        been validated, it answers ``0`` here, opening no Flush and leaving the
        buffered writes pending. Any other runs in one ``predicate_write``
        Flush: everything buffered before it executes and completes first,
        exactly as a dependent read's flush runs it, and the predicate's one
        statement after. It never enters the buffer, claims nothing, and
        publishes nothing about the rows it reached.

        A refusal planning the buffered writes leaves them pending and the
        transaction usable, and a failure executing them dooms it before the
        predicate is planned. A refusal planning the predicate's own statement
        fails the Flush without dooming the transaction or restoring the
        buffered writes it already executed; a failure lowering, executing, or
        enforcing that statement dooms it."""
        self._ensure_open()
        if prepared.mutation in ASSIGNMENT_MUTATIONS and not prepared.assigns:
            return 0
        opening = self.flush_opening
        if opening is None:
            return self._execute_predicate(prepared)
        with opening("predicate_write"):
            return self._execute_predicate(prepared)

    def _execute_predicate(self, prepared: PreparedPredicateInstruction) -> int:
        if self._admission:
            self._flush_buffer("predicate_write")
        step = self._planner.predicate_step(
            prepared,
            actor_identity=self._actor_identity,
            transaction_instant=self._transaction_instant,
        )
        try:
            return self.execute_counted_step(step)
        except BaseException as failure:
            self._lifetime.doom(failure)
            raise

    def buffer_target(self, prepared: PreparedTargetInstruction) -> None:
        """Admit a target write and buffer it — all of it, or nothing.

        An amendment that assigns no member is the empty write: it is dropped
        here, having been validated, before any condition, participation, or
        other pending work is consulted. A deletion or termination assigns
        nothing either and is never empty: it reaches the condition like every
        other target write. Every other target write is refused, with nothing
        buffered and the pending writes as they were, where:

        * this attempt admitted an insertion of the object, before or after a
          flush (``write-evidence-inserted``) — such an object is written
          through its insertion's source or a fresh read until commit;
        * it cannot join the object's pending writes
          (``write-evidence-already-claimed``) — another write of the object
          stands at another stated revision or observed state, a temporal one
          overlaps its window without stating exactly that window, an observed
          rectangle holding its start stands at another revision, or the write
          it meets is a destruction it would undo; or
        * under the Locking strategy, the stored state does not match the
          caller's stated revision (:class:`WritePreconditionError`).

        Under Locking, the participation the write needs is taken from a write
        of the same state already pending — over exactly its window, for a
        temporal object — else from a live read of exactly that state this
        attempt holds, else by reading the stored row under the shared lock
        through ``acquire_rows``, executing nothing pending. That read's root
        count decides first: more than one stored row is Cardinality
        Corruption, whatever those rows hold, and none means no row stands.
        A temporal object's row is read whole and kept with the write, for its
        range to reuse while it is still current (:class:`RetainedStartingRow`).
        The Optimistic strategy reads nothing: the caller's revision becomes
        the write's gate.
        A temporal target names its state by its stated Transaction-Time start
        and, on a Bitemporal object, by the coverage at its ``valid_from``.
        """
        self._ensure_open()
        if prepared.mutation in AMEND_MUTATIONS and not prepared.assigns:
            return
        item = target_write(prepared, inheritance.inheritance_facet_of(self.meta))
        gated = self._versioning.gates(item.target.identity, self.settings.preference)
        self._admission.admit_target(
            item, hold_stated_revision=None if gated else self._hold_stated_revision
        )

    def _hold_stated_revision[A: CallerConditioned](
        self, item: LicensedWrite[A]
    ) -> LicensedWrite[A]:
        """``item`` once the Locking strategy holds the revision its caller
        stated, answered with the row it read where it read one, or refused.

        Admission has already found no pending write proving that revision. A
        live read of exactly the stated state this attempt holds proves it,
        else the stored row is read under the shared lock; a temporal one is
        read whole and kept with the write as the state the read found at this
        point of the attempt's changes, named by its own coordinates.
        """
        condition: RevisionCondition = item.authority
        registry = self.source_registry
        if registry.has_live_observation(condition.state):
            return item
        read_at = registry.freshness
        target = item.target
        revision, row, document = self._stored_revision(target, condition.state)
        if not condition.holds(revision):
            raise condition.refusal()
        authority = item.authority
        if not isinstance(authority, TxStartConditioned):
            return item
        assert row is not None  # a stored revision was read off this row
        selection = self._family(target).member_selection
        shape = temporal_read.temporal_facet_of(self.meta).shape(target.identity)
        assert isinstance(shape, TransactionTimeOnly | Bitemporal)  # a temporal target
        state = TemporalObjectStateKey(
            item.object_key,
            milestone_edge(shape, PredecessorRow.over_row(selection, row, None, None), None),
        )
        starting_row = RetainedStartingRow(state, read_at, row, document)
        return replace(item, authority=replace(authority, starting_row=starting_row))

    def _stored_revision(
        self, target: CompiledEntity, state: VersionedObjectStateKey | TemporalObjectStateKey
    ) -> tuple[Revision | None, tuple[object, ...] | None, object | None]:
        """The revision the stored row of ``state``'s object stands at, read
        under the shared lock, or ``None`` where no row stands — judged once
        the read is over, from its root count first and the unique row's
        revision cell after — beside that row and its raw document, read
        whole for a temporal ``state``.

        A temporal object's row is the one holding ``state``'s Valid-Time
        start, where it has one.
        """
        match state:
            case TemporalObjectStateKey(milestone=milestone):
                valid_from, retains = milestone.valid_time_or_none, True
            case VersionedObjectStateKey():
                valid_from, retains = None, False
        key = state.object
        count, row, document = self.acquire_rows(
            TargetReadRequest(target, key, valid_from, retains=retains), consume_target
        )
        view = self._family(target)
        if count > 1:
            ((_name, value),) = key.primary_key
            raise cardinality_corruption(
                target.identity,
                KeyTarget(key_attributes=(view.primary_key.identity,), key_values=((value,),)),
                1,
                count,
            )
        if row is None:
            return None, None, None
        selection = view.member_selection
        shape = temporal_read.temporal_facet_of(self.meta).shape(target.identity)
        if isinstance(shape, TransactionTimeOnly | Bitemporal):
            start = row[selection.position(shape.transaction_time.start_attribute)]
            return normalize_instant(cast("dt.datetime", start)), row, document
        version = self._versioning.version_attribute(target.identity)
        assert version is not None  # preparation refuses a target with no revision
        return cast("int", row[selection.position(version)]), row, document

    def _family(self, entity: CompiledEntity) -> InheritanceEntityView:
        view = inheritance.inheritance_facet_of(self.meta).entity(entity.identity)
        if view is None:  # pragma: no cover - the facet covers every accepted Entity
            raise ValueError(f"{entity.identity.canonical}: the model declares no such entity")
        return view

    def read[T](self, read_fn: Callable[[], T]) -> T:
        """Serve a call-time read, force-flushing pending writes first.

        Read-your-own-writes: buffered writes are flushed inside the still-open
        atomic scope before the dependent read runs, so the read never observes
        stale in-transaction state. An abort still erases the force-flushed write
        (the DB rollback the enclosing transaction performs, upstream).
        """
        self._ensure_open()
        if self._admission:
            self.flush(trigger="read_dependency")
        return read_fn()

    def flush(self, *, trigger: FlushTrigger) -> None:
        """Plan the buffered writes and run the plan Write Group by Write
        Group, each group's steps executed and enforced through the injected
        :class:`~parallax.core._execution._unit_work.write_runner.ExecuteWriteSteps`.

        ``trigger`` names which flush reason this call is, and every caller
        already knows its own: :meth:`read` serves a read dependency and the
        attempt runs the boundary's pre-commit flush. The whole
        flush runs inside the injected :class:`OpenFlush`'s scope, so a
        planning refusal is inside the Flush rather than beside it and a Flush
        planning reduces to no DML at all still ends the way it began.

        Each settled write of the plan completes as soon as its group's steps
        succeed, before any step of a later group executes: it records the
        states it changed, continues or ends the authority of the sources whose
        state it advanced, transformed, or removed, retires the owned rows it
        removed, and registers the rows it opened. A deferred settled write
        binds at its turn against what every earlier group published, and
        executes in one group with the ready deferred writes bound beside it.
        What a
        flush's writes leave for its sources outlives the flush, and the
        current rows a later submission, or a later stage of the flush, may
        continue from are captured as they execute. The last stage of the
        pre-commit flush, which nothing follows, captures none and records
        nothing its writes leave for a source.

        A failure while executing, binding, or completing dooms the attempt's
        lifetime before it propagates, so a caller that catches it can do no
        further work and cannot commit. A refusal planning the flush's first
        stage precedes execution and leaves the transaction usable; one
        planning a later stage dooms it.

        The claims the pending writes took travel out with them: what a later
        write may claim is decided by what is still pending, and after a flush
        nothing is.
        """
        self._ensure_open()
        if not self._admission:
            return
        opening = self.flush_opening
        if opening is None:
            self._flush_buffer(trigger)
            return
        with opening(trigger):
            self._flush_buffer(trigger)

    def _flush_buffer(self, trigger: FlushTrigger) -> None:
        """Plan the buffered writes into stages and run each stage once the
        stages before it completed (`m-unit-work` *Flush stages*).

        The first stage settles before the buffer drains, so its planning
        refusal leaves the writes pending and the transaction usable. A later
        stage settles once an earlier one executed, so its refusal, like any
        execution failure, dooms the attempt. Every stage but the pre-commit
        flush's last captures what its writes leave, which a later stage's
        writes continue from.
        """
        admission = self._admission
        # Pending stages, last first, each popped as it settles: a settled
        # stage's plan is the flush's last reference to its writes, so it ends
        # with its iteration, and the starting rows a plan's deferred range
        # took over are released as it executes rather than held until the
        # flush ends.
        stages = list(reversed(self._planner.plan_stages(admission.composed_writes())))
        if not stages:
            admission.drain_planned()
            return
        concluding = trigger == "pre_commit"
        continuation = NO_CONTINUATION if len(stages) == 1 else FlushContinuation()
        first = True
        while stages:
            stage = stages.pop()
            final = not stages
            ownership = self.source_registry.planning_ownership(concluding=concluding and final)
            try:
                plan = self._planner.settle_stage(
                    stage,
                    WritePlanningRequest(
                        actor_identity=self._actor_identity,
                        transaction_instant=self._transaction_instant,
                        preference=self.settings.preference,
                        ownership=ownership,
                        continuation=continuation,
                        counts_unchanged_rows=self.settings.counts_unchanged_rows,
                    ),
                )
                del stage
                if first:
                    admission.drain_planned()
            except BaseException as failure:
                stages.clear()
                if not first:
                    self._lifetime.doom(failure)
                raise
            first = False
            try:
                self._run_write_plan(
                    plan,
                    ownership=ownership,
                    captures=not (concluding and final),
                    continuation=None if final else continuation,
                )
            except BaseException as failure:
                stages.clear()
                self._lifetime.doom(failure)
                raise
            finally:
                del plan

    def _run_write_plan(
        self,
        plan: WritePlan,
        *,
        ownership: TemporalWriteOwnership,
        captures: bool,
        continuation: FlushContinuation | None = None,
    ) -> None:
        """Execute ``plan``'s entries in order, completing each write of a
        Write Group, in order, as soon as the group's steps succeeded and before
        any step of a later group executes.

        A deferred write binds at its acquisition span's turn under
        ``ownership``, as every earlier group's completion left it, and
        executes in the group of the leading writes of its span whose coverage
        is read. The coverage reads of a span can run before an earlier group
        of it completes, and each group executes and completes before the next
        binds or reads. A write with no step still completes. A group that
        fails completes none of its writes, and nothing after it is read,
        bound, or executed.

        Where it ``captures``, the current rows a write describes are captured
        as their payloads are demanded and published with its completion. Each
        completed write's advances are recorded in ``continuation``, where a
        later stage of the flush continues from them.
        """
        audit: AuditDecoration | None = None
        for entry in plan.entries:
            match entry:
                case WriteGroup():
                    self._execute_write_group(entry, captures=captures, continuation=continuation)
                case AcquisitionSpan():
                    if audit is None:
                        audit = self._audit_decoration()
                    with write_groups(
                        entry,
                        acquire_rows=self.acquire_rows,
                        current=self.source_registry.is_unchanged_since,
                        ownership=ownership,
                        audit=audit,
                        payloads=self._planner.payloads,
                    ) as groups:
                        while (group := next(groups, None)) is not None:
                            try:
                                self._execute_write_group(
                                    group, captures=captures, continuation=continuation
                                )
                            finally:
                                group = None

    def _audit_decoration(self) -> AuditDecoration:
        return self._planner.audit_decoration(
            actor_identity=self._actor_identity, transaction_instant=self._transaction_instant
        )

    def _execute_write_group(
        self,
        group: WriteGroup,
        *,
        captures: bool,
        continuation: FlushContinuation | None = None,
    ) -> None:
        """Execute ``group``'s steps once and complete each of its writes, in
        order, once they all succeeded, with the current rows its execution
        captured where it ``captures``.

        However it ends, what the group's capture staged is released, and
        nothing here keeps the group or a write's captured rows."""
        writes = group.writes
        steps = group.steps
        capture = _GroupRowCapture.for_writes(writes) if captures else None
        write: SettledWrite | None = None
        captured: tuple[tuple[CurrentRowOutput, object | None], ...] = ()
        try:
            if capture is None:
                self.execute_write_steps(steps, effect_spans=group.effect_spans)
            else:
                self.execute_write_steps(steps, effect_spans=group.effect_spans, capture=capture)
            for write in writes:
                if capture is not None:
                    captured = capture.take_rows(write.current_outputs)
                self.source_registry.complete_write(write, captured=captured)
                if continuation is not None:
                    continuation.record(write)
                captured = ()
        finally:
            if capture is not None:
                capture.release()
            del group, writes, steps, write, captured

    def _ensure_open(self) -> None:
        self._lifetime.ensure_open()

    def discard(self) -> None:
        """Drop every buffered and in-memory effect of an attempt that will not
        commit.

        The rollback the attempt performs erases any force-flushed rows, and
        buffered claims are released with it: nothing this attempt
        wrote survives, so evidence a later attempt is handed is still about
        stored state.
        """
        self._admission.discard()
        self.source_registry.clear()
