from __future__ import annotations

from dataclasses import dataclass
from typing import Literal
from uuid import UUID

from parallax.core._execution._unit_work.uow import FlushTrigger
from parallax.core.execution_lifecycle._diagnostics import (
    ActivityFailure,
    DatabaseFailureDiagnostic,
)
from parallax.core.internal.auto_retry import RetryPolicy
from parallax.core.internal.concurrency import ConcurrencyPreference
from parallax.core.internal.db_port import (
    AccessMode,
    AcquisitionReason,
    CleanupResult,
    FallbackReason,
    IsolationLevel,
    Route,
    RoutePolicy,
)
from parallax.core.internal.diagnostics import FailureDiagnostic
from parallax.core.internal.sql_gen import LoweredStatement

type RootExecutionKind = Literal["read", "transaction_invocation", "stream"]
"""Which outermost Handle operation a Root Execution describes."""

type ResultRepresentation = Literal["typed", "wire"]
"""Which representation a Read or Stream publishes."""

type DatabaseCallKind = Literal["read", "write"]
"""Whether a Database Call ran a query or DML — carried so a failed call stays
classifiable without parsing its SQL."""


@dataclass(frozen=True, slots=True)
class RootExecution:
    """One top-level database operation, as a lifecycle Provider sees it.

    One outermost Handle operation and everything it causally contains.

    ``id`` is a random UUIDv4 whose equality and canonical text are meaningful;
    concurrent outermost operations are distinct roots with independent
    sequences and no implied global order.
    """

    id: UUID
    kind: RootExecutionKind


@dataclass(frozen=True, slots=True)
class _Event:
    """The correlation envelope every transition carries.

    ``sequence`` is the one-based contiguous delivery position within the root,
    assigned immediately before delivery. ``activity_id`` is one-based and
    contiguous within the root, assigned by a Started transition and reused by
    its Finished peer. ``parent_activity_id`` is absent only for the root
    activity; otherwise it names an activity started earlier in the same root.

    Never constructed directly: it exists so the envelope has one definition
    rather than one per transition, while each transition stays a concrete type
    admitting only its own fields.
    """

    execution_id: UUID
    sequence: int
    activity_id: int
    parent_activity_id: int | None


@dataclass(frozen=True, slots=True)
class ReadCompleted:
    """A read returned its result."""


@dataclass(frozen=True, slots=True)
class ReadFailed:
    """A read failed before returning a result."""

    failure: ActivityFailure


type ReadOutcome = ReadCompleted | ReadFailed
"""How a Read ended, a closed union of exactly one member."""


@dataclass(frozen=True, slots=True)
class ReadStarted(_Event):
    """A Read opened over ``target`` for ``purpose``.

    ``purpose`` is the representation it publishes, ``row-acquisition`` for
    the Read of a write's target acquisition, or ``reservation`` for the Read
    an insert's key reservation runs as; neither of the last two publishes. It
    starts after public preflight and any read-dependency Flush, and
    spans planning, lowering, all of its Database Calls, conversion,
    materialization, and publication. ``edition`` is the Model Edition a
    standalone Read adopted for itself, and ``None`` for a participating Read,
    whose attempt already stated the edition it inherits.
    """

    target: str
    purpose: ResultRepresentation | Literal["row-acquisition", "reservation"]
    edition: str | None


@dataclass(frozen=True, slots=True)
class ReadFinished(_Event):
    """The Read reached its terminal outcome."""

    outcome: ReadOutcome


@dataclass(frozen=True, slots=True)
class DatabaseReadCompleted:
    """A query finished; carries the number of rows the database returned.

    A query call's completion: the PHYSICAL number of rows the statement
    returned — never a count of result roots, unique graph nodes, or projection
    views.
    """

    returned_rows: int


@dataclass(frozen=True, slots=True)
class DatabaseWriteCompleted:
    """A write statement finished; carries the affected-row count the driver reported.

    A count that falls short of what the step addressed is still a COMPLETION —
    the call reached the database and came back — and post-call enforcement of
    that shortfall is the enclosing Flush's failure, not the call's.
    """

    affected_rows: int


@dataclass(frozen=True, slots=True)
class DatabaseWriteRowsCompleted:
    """A row-returning write statement finished; carries the number of rows returned.

    A row-producing DML call's completion: the PHYSICAL number of rows the
    statement returned — neither an affected-row count nor a count of the
    mutations it made, since one returned row may describe several.
    """

    returned_rows: int


@dataclass(frozen=True, slots=True)
class DatabaseCallFailed:
    """A statement failed."""

    diagnostic: DatabaseFailureDiagnostic


@dataclass(frozen=True, slots=True)
class DatabaseCallNotExecuted:
    """A statement confirmed never to have run.

    The call was presented to the port and confirmed never to execute: an
    earlier call of the same transport invocation failed, or the transport
    established it never sent the statement. It carries no count and no
    diagnostic of its own.
    """


@dataclass(frozen=True, slots=True)
class DatabaseCallUnconfirmed:
    """A statement whose execution cannot be confirmed, because its transport was interrupted.

    Whether the call executed cannot be established, because the transport
    invocation carrying it was interrupted.

    ``diagnostic`` describes that transport failure, shared by every call it
    left unconfirmed; it does not claim this statement failed.
    """

    diagnostic: DatabaseFailureDiagnostic


type DatabaseCallOutcome = (
    DatabaseReadCompleted
    | DatabaseWriteCompleted
    | DatabaseWriteRowsCompleted
    | DatabaseCallFailed
    | DatabaseCallNotExecuted
    | DatabaseCallUnconfirmed
)
"""How a Database Call ended, a closed union of exactly one member."""


@dataclass(frozen=True, slots=True)
class DatabaseCallStarted(_Event):
    """A statement is about to be sent to the database.

    One statement is about to be presented to the port, alone or as one of
    the statements a read pipeline or an ordered transport invocation presents;
    none of these proves it executes.

    ``statement`` is the exact deeply immutable Lowered Statement presented to
    the port. It is BORROWED for synchronous delivery: neither its text nor its
    binds are copied, and a Handler that retains it violates the Handler
    contract.
    """

    target: str
    kind: DatabaseCallKind
    statement: LoweredStatement


@dataclass(frozen=True, slots=True)
class DatabaseCallFinished(_Event):
    """A statement finished, however it finished.

    ``statement`` repeats the same borrowed value Started carried.
    ``duration_ns`` is monotonic elapsed time around the port invocation alone:
    the clock starts after Started has been delivered and stops before Finished
    is constructed, so Handler time stays outside it.

    ``shared_timing_id`` is ``None`` for a call the port ran alone. Calls one
    read pipeline or ordered transport invocation carried all name the Activity
    ID of its first call there and all report that invocation's one duration, so
    their durations overlap and are charged once per identity, never summed.
    """

    statement: LoweredStatement
    duration_ns: int
    outcome: DatabaseCallOutcome
    shared_timing_id: int | None = None


@dataclass(frozen=True, slots=True)
class FlushCompleted:
    """A flush sent all its pending writes to the database.

    Every write the Flush still held after planning, and the statement of
    the predicate-selected write it executed for where there is one, reached
    the database.

    A Flush planning reduced to no DML at all completes exactly like one that
    ran statements: the buffer was spent either way.
    """


@dataclass(frozen=True, slots=True)
class FlushFailed:
    """A flush failed before sending all its pending writes."""

    failure: ActivityFailure


type FlushOutcome = FlushCompleted | FlushFailed
"""How a Flush ended, a closed union of exactly one member."""


@dataclass(frozen=True, slots=True)
class FlushStarted(_Event):
    """Pending writes are being flushed to the database.

    A nonempty unit-of-work buffer, or a predicate-selected write with
    whatever is buffered before it, is being flushed for ``trigger``.

    It starts BEFORE planning, so a Flush a planning refusal ended is still a
    Flush that started, and it spans planning, lowering, every Database Call, and
    affected-row enforcement. An empty buffer, or an empty predicate-selected
    write, produces no activity at all.
    """

    trigger: FlushTrigger


@dataclass(frozen=True, slots=True)
class FlushFinished(_Event):
    """The Flush reached its terminal outcome."""

    outcome: FlushOutcome


@dataclass(frozen=True, slots=True)
class OuterInvocation:
    """The transaction call that opened the transaction, and so the root activity.

    It contains every physical attempt and every joined invocation beneath them.

    ``access_mode`` and ``isolation`` are what this invocation REQUESTED of
    every attempt's boundary, each ``None`` where it requested none. Neither is
    what the database went on to use: a request naming none leaves the
    adapter's own default, which nothing above the port knows, so reporting
    that default here would state a fact this invocation never established.

    ``concurrency`` is the resolved Concurrency Preference of a writable
    invocation, and ``None`` for a read-only one, which resolves none. ``retry``
    is the Retry Policy object the invocation's attempts run under.
    """

    access_mode: AccessMode | None
    concurrency: ConcurrencyPreference | None
    retry: RetryPolicy
    isolation: IsolationLevel | None


@dataclass(frozen=True, slots=True)
class JoinedInvocation:
    """A transaction call that joined a transaction already running on this thread.

    It shares the outer root, sequence, unit of work, and transaction, and runs
    no attempt of its own, so it carries neither concurrency nor retry policy:
    both were resolved by the invocation it joined.
    """


type TransactionInvocation = OuterInvocation | JoinedInvocation
"""Which of the two calls to callback demarcation started, a closed union."""


@dataclass(frozen=True, slots=True)
class OuterInvocationCommitted:
    """The outer transaction committed and returned the callback's value."""


@dataclass(frozen=True, slots=True)
class OuterInvocationFailed:
    """The outer transaction did not commit.

    The boundary did not commit, whatever its attempts did on the way.
    """

    failure: ActivityFailure


@dataclass(frozen=True, slots=True)
class JoinedInvocationReturned:
    """The nested callback returned.

    It says nothing about the physical transaction, which is still open and
    still owned by the invocation this one joined.
    """


@dataclass(frozen=True, slots=True)
class JoinedInvocationRaised:
    """The nested callback raised, which dooms the transaction it joined."""

    failure: ActivityFailure


type TransactionInvocationOutcome = (
    OuterInvocationCommitted
    | OuterInvocationFailed
    | JoinedInvocationReturned
    | JoinedInvocationRaised
)
"""How a Transaction Invocation ended, a closed union of exactly one member."""


@dataclass(frozen=True, slots=True)
class TransactionInvocationStarted(_Event):
    """A `transact` or `read_only` call started."""

    invocation: TransactionInvocation


@dataclass(frozen=True, slots=True)
class TransactionInvocationFinished(_Event):
    """The invocation reached its terminal outcome."""

    outcome: TransactionInvocationOutcome


type AttemptPhase = Literal["callback", "pre_commit", "commit"]
"""Where inside a physical attempt its failure arose.

``callback`` covers the callback itself and everything it caused — joined
invocations, reads, and read-dependency flushes. ``pre_commit`` is the final
automatic flush after the callback returned. ``commit`` is the durability call.
"""


@dataclass(frozen=True, slots=True)
class AttemptFailure:
    """What ended one physical attempt.

    ``retry_eligible`` is the classifier's verdict and is INDEPENDENT of the
    budget that remained: an exhausting attempt still reports the truth about the
    failure, and a rollback failure reports it even though it is never retried.
    """

    phase: AttemptPhase
    failure: ActivityFailure
    retry_eligible: bool


@dataclass(frozen=True, slots=True)
class AttemptCommitted:
    """The attempt committed, so the invocation it belongs to is over."""


@dataclass(frozen=True, slots=True)
class AttemptRolledBack:
    """Something ended the attempt and the rollback completed."""

    failure: AttemptFailure


@dataclass(frozen=True, slots=True)
class AttemptRollbackFailed:
    """The rollback the attempt's failure required did not complete.

    Both live failures are reported because either alone misreports what
    happened, and what the attempt left behind is unknown — which is why this
    outcome is never retried however retry-eligible its trigger was.
    """

    triggering_failure: AttemptFailure
    rollback_failure: FailureDiagnostic


@dataclass(frozen=True, slots=True)
class AttemptBeginFailed:
    """A transaction attempt could not begin, so its callback never ran.

    Terminal without retry however retriable the error's own category is: no
    work ran that a re-execution could repeat. It carries an Activity Failure
    rather than an Attempt Failure because there is no phase inside the attempt
    to locate and no classifier verdict to report — but the attribution is a
    real question rather than a settled one: an attempt whose Acquisition failed
    holds that child, so its failure is Caused by it, while a boundary that
    refused to open after a connection was acquired is the attempt's own Direct
    failure. Either way the invocation above finishes caused by this attempt.
    """

    failure: ActivityFailure


type TransactionAttemptOutcome = (
    AttemptCommitted | AttemptRolledBack | AttemptRollbackFailed | AttemptBeginFailed
)
"""How a Transaction Attempt ended, a closed union of exactly one member."""


@dataclass(frozen=True, slots=True)
class TransactionAttemptStarted(_Event):
    """A transaction attempt started.

    One physical attempt is running under the Model Edition it adopted.

    It starts after adoption and before the database boundary is asked to
    begin, so a begin failure is an outcome of this attempt rather than the
    absence of one. ``edition`` is the whole of what is attempt-specific: which
    attempt of the invocation this is reads off the correlation envelope, and
    the policy it runs under was stated by the invocation that opened it, but
    the edition may differ from one attempt to the next.
    """

    edition: str


@dataclass(frozen=True, slots=True)
class TransactionAttemptFinished(_Event):
    """The attempt reached its terminal outcome."""

    outcome: TransactionAttemptOutcome


@dataclass(frozen=True, slots=True)
class StreamExhausted:
    """A stream yielded its last page.

    The stream yielded its last page and finished at the moment that was
    discovered.
    """


@dataclass(frozen=True, slots=True)
class StreamClosedEarly:
    """The caller stopped a stream before it was exhausted.

    The caller stopped before exhaustion — a break, an explicit close, an
    exception of its own, or a cancellation.

    It describes only that the stream ended early. The caller's control flow is
    untouched: an exception that ended the iteration still propagates as itself,
    and this outcome never turns into one.
    """


@dataclass(frozen=True, slots=True)
class StreamFailed:
    """Parallax's own work ended a stream with an error.

    Parallax's own work ended the stream: planning, a database call,
    conversion, materialization, invalid data, or resource cleanup.

    Reserved for those. Once a stream is exhausted a later caller error cannot
    rewrite the outcome into this one.
    """

    failure: ActivityFailure


type StreamOutcome = StreamExhausted | StreamClosedEarly | StreamFailed
"""How a Stream ended, a closed union of exactly one member."""


@dataclass(frozen=True, slots=True)
class StreamStarted(_Event):
    """A stream over ``target`` opened and is about to be iterated.

    Constructing a stream emits nothing: this is delivered only once context
    entry has succeeded. ``batch_size`` is the stream's ``page_size``, keeping
    the core lifecycle vocabulary; it is what makes its Stream Batch children
    countable against a result the events never size. ``edition`` is the Model Edition a
    standalone stream adopted at entry, and ``None`` for a participating
    stream, whose attempt already stated the edition it inherits.
    """

    target: str
    purpose: ResultRepresentation
    batch_size: int
    edition: str | None


@dataclass(frozen=True, slots=True)
class StreamFinished(_Event):
    """The stream reached its terminal outcome."""

    outcome: StreamOutcome


@dataclass(frozen=True, slots=True)
class StreamBatchCompleted:
    """A stream page is ready to yield.

    The whole page is ready to yield, a page that kept no root included.
    """


@dataclass(frozen=True, slots=True)
class StreamBatchFailed:
    """A stream page failed before it was ready."""

    failure: ActivityFailure


type StreamBatchOutcome = StreamBatchCompleted | StreamBatchFailed
"""How a Stream Batch ended, a closed union of exactly one member."""


@dataclass(frozen=True, slots=True)
class StreamBatchStarted(_Event):
    """One requested page opened.

    It carries no page-specific fields: which page of the stream this is reads
    off the correlation envelope, and the size it was requested at was stated by
    the stream that opened it. A batch is the page-read activity in its own
    right and never nests a Read.
    """


@dataclass(frozen=True, slots=True)
class StreamBatchFinished(_Event):
    """The page reached its terminal outcome."""

    outcome: StreamBatchOutcome


@dataclass(frozen=True, slots=True)
class ConnectionAcquired:
    """Exclusive use of a connection was granted to the activity that asked.

    It names what was established rather than repeating the activity's name: an
    acquisition that ends any other way ended without one. It carries the
    portable routing role the lease landed on and the fallback that put it
    there, never connection identity — which connection, where it is, and what
    it is are the adapter's own and never leave it.
    """

    route: Route
    fallback: FallbackReason | None


@dataclass(frozen=True, slots=True)
class AcquisitionFailed:
    """Connection acquisition failed; `reason` says why.

    ``failure`` is the acquisition's own Activity Failure, which is always
    Direct: an acquisition opens no child, so there is nothing beneath it to
    name. The activity that asked holds it afterwards, which is what makes that
    activity's own failure Caused by this one.

    ``cleanup_result`` is what the partial cleanup a failed acquisition already
    ran ESTABLISHED, and ``None`` where the attempt never reached ownership of
    anything to clean up. It rides here rather than on a Release, because no
    scope was granted: a Release would claim a hold that never existed.

    ``route`` is the route whose failure was terminal and ``fallback`` any
    fallback taken on the way to it; ``route`` is ``None`` where the
    acquisition was refused before any route was selected.
    """

    reason: AcquisitionReason
    failure: ActivityFailure
    cleanup_result: CleanupResult | None
    route: Route | None
    fallback: FallbackReason | None


type AcquisitionOutcome = ConnectionAcquired | AcquisitionFailed
"""How an Acquisition ended, a closed union of exactly one member."""


@dataclass(frozen=True, slots=True)
class AcquisitionStarted(_Event):
    """An activity is asking for a database connection.

    ``route_policy`` is the routing role the acquisition requested — the
    operation's own, or ``writer_only`` once it has fallen back — and ``None``
    for a key reservation's acquisition, which the writer's reservation
    capacity serves under no Route Policy. Which activity is asking reads off
    the correlation envelope, and everything about the connection itself — its
    pool, its identity, its configuration — belongs to the adapter and never
    becomes observable here.
    """

    route_policy: RoutePolicy | None


@dataclass(frozen=True, slots=True)
class AcquisitionFinished(_Event):
    """The acquisition reached its terminal outcome.

    ``duration_ns`` is monotonic elapsed time around the acquisition call
    alone: the clock starts after Started has been delivered and stops before
    this is constructed, so a slow Handler stays outside it. It measures a
    composition-level call rather than exact physical checkout time, and it
    includes the cleanup a failed acquisition ran over what it had taken.
    """

    duration_ns: int
    outcome: AcquisitionOutcome


@dataclass(frozen=True, slots=True)
class ReleaseStarted(_Event):
    """The connection this activity held is being given back.

    Delivered only for an acquisition that succeeded: a failed one granted no
    hold to end, and inherited work gives back nothing it never took.
    """


@dataclass(frozen=True, slots=True)
class ReleaseFinished(_Event):
    """The connection was let go, and ``cleanup_result`` says what that established.

    ``duration_ns`` brackets the release call alone — revocation, the cleanup
    sequence, and the handoff — while ``hold_duration_ns`` spans the whole
    exclusive use, from the moment the acquisition call returned through the
    moment this release completed. The hold therefore includes the Acquisition
    Finished delivery, every Handler that ran during the operation, and any
    pause a stream's consumer took: it is what the operation OCCUPIED, not what
    it spent on the database.

    ``cleanup_result`` is the same detached value the adapter reports to its
    caller, never a second disposition vocabulary. It never rewrites the
    outcome of the activity above: a read that published, a stream that
    exhausted, and a transaction that committed each keep what they
    established whatever the release ran into. ``None`` is absence — a context
    that established nothing on the way out, which a conforming adapter does
    not do — rather than a successful release.
    """

    duration_ns: int
    hold_duration_ns: int
    cleanup_result: CleanupResult | None


type ActivityStarted = (
    ReadStarted
    | FlushStarted
    | DatabaseCallStarted
    | TransactionInvocationStarted
    | TransactionAttemptStarted
    | StreamStarted
    | StreamBatchStarted
    | AcquisitionStarted
    | ReleaseStarted
)
"""Every transition that opens an activity and assigns its ``activity_id``."""

type ActivityFinished = (
    ReadFinished
    | FlushFinished
    | DatabaseCallFinished
    | TransactionInvocationFinished
    | TransactionAttemptFinished
    | StreamFinished
    | StreamBatchFinished
    | AcquisitionFinished
    | ReleaseFinished
)
"""Every transition that closes an activity with its terminal outcome."""

type ExecutionEvent = ActivityStarted | ActivityFinished
"""Any lifecycle event a Handler receives."""
