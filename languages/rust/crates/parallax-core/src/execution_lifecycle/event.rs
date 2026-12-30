use std::time::Duration;

use super::diagnostic::{DatabaseFailureDiagnostic, FailureDiagnostic};
use super::provider::ExecutionId;
use crate::auto_retry::RetryPolicy;
use crate::concurrency::Concurrency;
use crate::model::EntityIdentity;
use crate::port::{
    AccessMode, ConnectionAcquisitionReason, ConnectionReleaseOutcome, IsolationLevel, ReadPolicy,
    RouteSelection, Statement,
};
use crate::provenance::ModelEdition;

/// A transition of one activity of a root execution: it started, or it
/// finished. What it refers to is lent for the call that delivers it.
#[derive(Debug)]
pub enum ExecutionEvent<'a> {
    ReadStarted(ReadStarted<'a>),
    ReadFinished(ReadFinished<'a>),
    FlushStarted(FlushStarted),
    FlushFinished(FlushFinished<'a>),
    DatabaseCallStarted(DatabaseCallStarted<'a>),
    DatabaseCallFinished(DatabaseCallFinished<'a>),
    TransactionInvocationStarted(TransactionInvocationStarted),
    TransactionInvocationFinished(TransactionInvocationFinished<'a>),
    TransactionAttemptStarted(TransactionAttemptStarted<'a>),
    TransactionAttemptFinished(TransactionAttemptFinished<'a>),
    StreamStarted(StreamStarted<'a>),
    StreamFinished(StreamFinished<'a>),
    StreamPageStarted(StreamPageStarted),
    StreamPageFinished(StreamPageFinished<'a>),
    ConnectionAcquisitionStarted(ConnectionAcquisitionStarted),
    ConnectionAcquisitionFinished(ConnectionAcquisitionFinished<'a>),
    ConnectionReleaseStarted(ConnectionReleaseStarted),
    ConnectionReleaseFinished(ConnectionReleaseFinished<'a>),
}

impl ExecutionEvent<'_> {
    fn envelope(&self) -> &Envelope {
        match self {
            Self::ReadStarted(event) => &event.envelope,
            Self::ReadFinished(event) => &event.envelope,
            Self::FlushStarted(event) => &event.envelope,
            Self::FlushFinished(event) => &event.envelope,
            Self::DatabaseCallStarted(event) => &event.envelope,
            Self::DatabaseCallFinished(event) => &event.envelope,
            Self::TransactionInvocationStarted(event) => &event.envelope,
            Self::TransactionInvocationFinished(event) => &event.envelope,
            Self::TransactionAttemptStarted(event) => &event.envelope,
            Self::TransactionAttemptFinished(event) => &event.envelope,
            Self::StreamStarted(event) => &event.envelope,
            Self::StreamFinished(event) => &event.envelope,
            Self::StreamPageStarted(event) => &event.envelope,
            Self::StreamPageFinished(event) => &event.envelope,
            Self::ConnectionAcquisitionStarted(event) => &event.envelope,
            Self::ConnectionAcquisitionFinished(event) => &event.envelope,
            Self::ConnectionReleaseStarted(event) => &event.envelope,
            Self::ConnectionReleaseFinished(event) => &event.envelope,
        }
    }

    #[must_use]
    pub fn execution_id(&self) -> ExecutionId {
        self.envelope().execution_id
    }

    /// The event's position in its root's delivery, from one and without gaps.
    #[must_use]
    pub fn sequence(&self) -> u64 {
        self.envelope().sequence
    }

    /// The activity that started or finished, numbered from one in the order
    /// its root's activities start.
    #[must_use]
    pub fn activity_id(&self) -> u64 {
        self.envelope().activity_id
    }

    /// The activity this one runs under, none for the root's own.
    #[must_use]
    pub fn parent_activity_id(&self) -> Option<u64> {
        self.envelope().parent_activity_id
    }
}

/// Where an event stands among its root's.
#[derive(Debug, Clone, Copy)]
pub(super) struct Envelope {
    pub(super) execution_id: ExecutionId,
    pub(super) sequence: u64,
    pub(super) activity_id: u64,
    pub(super) parent_activity_id: Option<u64>,
}

/// Why an activity failed.
#[derive(Debug, Clone, Copy)]
pub enum ActivityFailure<'a> {
    /// The failure arose in the activity itself.
    Direct(&'a FailureDiagnostic),
    /// The failure is one a child of the activity reported.
    Caused {
        diagnostic: &'a FailureDiagnostic,
        cause_activity_id: u64,
    },
}

impl<'a> ActivityFailure<'a> {
    #[must_use]
    pub fn diagnostic(&self) -> &'a FailureDiagnostic {
        match self {
            Self::Direct(diagnostic) | Self::Caused { diagnostic, .. } => diagnostic,
        }
    }

    #[must_use]
    pub fn cause_activity_id(&self) -> Option<u64> {
        match self {
            Self::Direct(_) => None,
            Self::Caused {
                cause_activity_id, ..
            } => Some(*cause_activity_id),
        }
    }
}

/// What a Read or a stream is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReadPurpose {
    /// It publishes an entity's structs.
    Typed,
    /// It publishes Wire rows.
    Wire,
    /// It acquires the row a write targets.
    RowAcquisition,
    /// It reserves keys of a key sequence.
    Reservation,
}

impl ReadPurpose {
    /// The purpose as `m-execution-lifecycle` spells it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Typed => "typed",
            Self::Wire => "wire",
            Self::RowAcquisition => "row-acquisition",
            Self::Reservation => "reservation",
        }
    }
}

/// A Read started: its plan is built, and nothing has been acquired for it.
#[derive(Debug)]
pub struct ReadStarted<'a> {
    pub(super) envelope: Envelope,
    pub(super) target: &'a EntityIdentity,
    pub(super) purpose: ReadPurpose,
    pub(super) edition: Option<&'a ModelEdition>,
}

impl<'a> ReadStarted<'a> {
    #[must_use]
    pub fn target(&self) -> &'a EntityIdentity {
        self.target
    }

    #[must_use]
    pub fn purpose(&self) -> ReadPurpose {
        self.purpose
    }

    /// The edition of the model a Read that is a root adopted.
    #[must_use]
    pub fn edition(&self) -> Option<&'a ModelEdition> {
        self.edition
    }
}

/// A Read finished: its result is published, or it failed.
#[derive(Debug)]
pub struct ReadFinished<'a> {
    pub(super) envelope: Envelope,
    pub(super) outcome: ReadOutcome<'a>,
}

impl<'a> ReadFinished<'a> {
    #[must_use]
    pub fn outcome(&self) -> ReadOutcome<'a> {
        self.outcome
    }
}

#[derive(Debug, Clone, Copy)]
pub enum ReadOutcome<'a> {
    Completed,
    Failed(ActivityFailure<'a>),
}

/// Why a transaction writes what it buffered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FlushTrigger {
    /// A read of the transaction sees every write buffered before it.
    ReadDependency,
    /// A predicate write runs after every write buffered before it.
    PredicateWrite,
    /// The transaction is about to commit.
    PreCommit,
}

impl FlushTrigger {
    /// The trigger as `m-execution-lifecycle` spells it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::ReadDependency => "read-dependency",
            Self::PredicateWrite => "predicate-write",
            Self::PreCommit => "pre-commit",
        }
    }
}

/// A Flush of one or more buffered writes started, and nothing of it is
/// planned.
#[derive(Debug)]
pub struct FlushStarted {
    pub(super) envelope: Envelope,
    pub(super) trigger: FlushTrigger,
}

impl FlushStarted {
    #[must_use]
    pub fn trigger(&self) -> FlushTrigger {
        self.trigger
    }
}

/// A Flush finished: each of its writes affected the rows it must, or it
/// failed.
#[derive(Debug)]
pub struct FlushFinished<'a> {
    pub(super) envelope: Envelope,
    pub(super) outcome: FlushOutcome<'a>,
}

impl<'a> FlushFinished<'a> {
    #[must_use]
    pub fn outcome(&self) -> FlushOutcome<'a> {
        self.outcome
    }
}

#[derive(Debug, Clone, Copy)]
pub enum FlushOutcome<'a> {
    Completed,
    Failed(ActivityFailure<'a>),
}

/// Whether a Database Call reads or writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DatabaseCallKind {
    Read,
    Write,
}

impl DatabaseCallKind {
    /// The kind as `m-execution-lifecycle` spells it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Write => "write",
        }
    }
}

/// A statement is about to be presented to the database.
#[derive(Debug)]
pub struct DatabaseCallStarted<'a> {
    pub(super) envelope: Envelope,
    pub(super) target: &'a EntityIdentity,
    pub(super) kind: DatabaseCallKind,
    pub(super) statement: &'a Statement,
}

impl<'a> DatabaseCallStarted<'a> {
    /// The entity the statement reads or writes.
    #[must_use]
    pub fn target(&self) -> &'a EntityIdentity {
        self.target
    }

    #[must_use]
    pub fn kind(&self) -> DatabaseCallKind {
        self.kind
    }

    #[must_use]
    pub fn statement(&self) -> &'a Statement {
        self.statement
    }
}

/// A statement was answered, or will not be.
#[derive(Debug)]
pub struct DatabaseCallFinished<'a> {
    pub(super) envelope: Envelope,
    pub(super) statement: &'a Statement,
    pub(super) duration: Duration,
    pub(super) shared_timing_id: Option<u64>,
    pub(super) outcome: DatabaseCallOutcome<'a>,
}

impl<'a> DatabaseCallFinished<'a> {
    #[must_use]
    pub fn statement(&self) -> &'a Statement {
        self.statement
    }

    /// How long the port took to answer the invocation that carried the
    /// statement.
    #[must_use]
    pub fn duration(&self) -> Duration {
        self.duration
    }

    /// The first call of the invocation the statement was presented in with
    /// others or as a group of its own. Each call naming it reports that
    /// invocation's one duration, which is counted once.
    #[must_use]
    pub fn shared_timing_id(&self) -> Option<u64> {
        self.shared_timing_id
    }

    #[must_use]
    pub fn outcome(&self) -> DatabaseCallOutcome<'a> {
        self.outcome
    }
}

#[derive(Debug, Clone, Copy)]
pub enum DatabaseCallOutcome<'a> {
    ReadCompleted {
        returned_rows: u64,
    },
    WriteCompleted {
        affected_rows: u64,
    },
    /// A write that returns rows completed. How many it returned is no count of
    /// the rows it affected.
    WriteRowsCompleted {
        returned_rows: u64,
    },
    /// The call failed, or the read pipeline that carried it did, which says of
    /// no one statement that it was the one to fail.
    Failed(DatabaseFailureDiagnostic<'a>),
    /// The statement did not run, because an earlier one of its invocation
    /// failed or because it was never sent.
    NotExecuted,
    /// Whether the statement ran is not known. The diagnostic is that of what
    /// ended its invocation, and says nothing of the statement.
    Unconfirmed(DatabaseFailureDiagnostic<'a>),
}

/// A transaction was asked for, and no attempt of it has begun.
#[derive(Debug)]
pub struct TransactionInvocationStarted {
    pub(super) envelope: Envelope,
    pub(super) access_mode: AccessMode,
    pub(super) isolation: IsolationLevel,
    pub(super) retry_policy: RetryPolicy,
    pub(super) concurrency: Option<Concurrency>,
}

impl TransactionInvocationStarted {
    #[must_use]
    pub fn access_mode(&self) -> AccessMode {
        self.access_mode
    }

    #[must_use]
    pub fn isolation(&self) -> IsolationLevel {
        self.isolation
    }

    #[must_use]
    pub fn retry_policy(&self) -> RetryPolicy {
        self.retry_policy
    }

    /// The strategy a writable transaction prefers, none for a read-only one.
    #[must_use]
    pub fn concurrency(&self) -> Option<Concurrency> {
        self.concurrency
    }
}

/// A transaction finished, after its last attempt.
#[derive(Debug)]
pub struct TransactionInvocationFinished<'a> {
    pub(super) envelope: Envelope,
    pub(super) outcome: TransactionInvocationOutcome<'a>,
}

impl<'a> TransactionInvocationFinished<'a> {
    #[must_use]
    pub fn outcome(&self) -> TransactionInvocationOutcome<'a> {
        self.outcome
    }
}

#[derive(Debug, Clone, Copy)]
pub enum TransactionInvocationOutcome<'a> {
    Committed,
    Failed(ActivityFailure<'a>),
}

/// An attempt of a transaction started, and nothing has been acquired for it.
#[derive(Debug)]
pub struct TransactionAttemptStarted<'a> {
    pub(super) envelope: Envelope,
    pub(super) edition: &'a ModelEdition,
}

impl<'a> TransactionAttemptStarted<'a> {
    /// The edition of the model the attempt adopted, which a later attempt may
    /// not share.
    #[must_use]
    pub fn edition(&self) -> &'a ModelEdition {
        self.edition
    }
}

/// An attempt of a transaction finished, its connection given back.
#[derive(Debug)]
pub struct TransactionAttemptFinished<'a> {
    pub(super) envelope: Envelope,
    pub(super) outcome: TransactionAttemptOutcome<'a>,
}

impl<'a> TransactionAttemptFinished<'a> {
    #[must_use]
    pub fn outcome(&self) -> TransactionAttemptOutcome<'a> {
        self.outcome
    }
}

#[derive(Debug, Clone, Copy)]
pub enum TransactionAttemptOutcome<'a> {
    Committed,
    /// The attempt ended without a confirmed commit because of this failure. A
    /// transaction dropped while its commit ran ends so too, and that commit
    /// may still succeed.
    RolledBack(AttemptFailure<'a>),
    /// The attempt failed, and then so did its rollback. The caller receives
    /// the first failure alone.
    RollbackFailed {
        trigger: AttemptFailure<'a>,
        rollback: &'a FailureDiagnostic,
    },
    /// No transaction was opened, so the closure never ran and nothing retries.
    BeginFailed(ActivityFailure<'a>),
}

/// What an attempt that had begun failed with.
#[derive(Debug, Clone, Copy)]
pub struct AttemptFailure<'a> {
    pub(super) phase: AttemptPhase,
    pub(super) failure: ActivityFailure<'a>,
    pub(super) retry_eligible: bool,
}

impl<'a> AttemptFailure<'a> {
    /// What the attempt was doing as it failed.
    #[must_use]
    pub fn phase(&self) -> AttemptPhase {
        self.phase
    }

    #[must_use]
    pub fn failure(&self) -> ActivityFailure<'a> {
        self.failure
    }

    /// Whether the retry policy admits another attempt after this failure,
    /// whether or not its bound is spent and whether or not the attempt could
    /// roll back.
    #[must_use]
    pub fn retry_eligible(&self) -> bool {
        self.retry_eligible
    }
}

/// How far an attempt that had begun came.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AttemptPhase {
    /// The closure ran, or had doomed the attempt as it returned.
    Callback,
    /// What the closure left buffered was being written.
    PreCommit,
    Commit,
}

impl AttemptPhase {
    /// The phase as `m-execution-lifecycle` spells it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Callback => "callback",
            Self::PreCommit => "pre-commit",
            Self::Commit => "commit",
        }
    }
}

/// A stream was first polled and its query planned, and no page of it is read.
#[derive(Debug)]
pub struct StreamStarted<'a> {
    pub(super) envelope: Envelope,
    pub(super) target: &'a EntityIdentity,
    pub(super) purpose: ReadPurpose,
    pub(super) page_size: u64,
    pub(super) edition: Option<&'a ModelEdition>,
}

impl<'a> StreamStarted<'a> {
    #[must_use]
    pub fn target(&self) -> &'a EntityIdentity {
        self.target
    }

    /// [`ReadPurpose::Typed`] or [`ReadPurpose::Wire`], as what it publishes.
    #[must_use]
    pub fn purpose(&self) -> ReadPurpose {
        self.purpose
    }

    /// The most roots one of its pages holds, at least one.
    #[must_use]
    pub fn page_size(&self) -> u64 {
        self.page_size
    }

    /// The edition of the model a stream that is a root adopted for all its
    /// pages.
    #[must_use]
    pub fn edition(&self) -> Option<&'a ModelEdition> {
        self.edition
    }
}

/// A stream ended, or its caller let go of it.
#[derive(Debug)]
pub struct StreamFinished<'a> {
    pub(super) envelope: Envelope,
    pub(super) outcome: StreamOutcome<'a>,
}

impl<'a> StreamFinished<'a> {
    #[must_use]
    pub fn outcome(&self) -> StreamOutcome<'a> {
        self.outcome
    }
}

#[derive(Debug, Clone, Copy)]
pub enum StreamOutcome<'a> {
    /// It was asked for a root after its last.
    Exhausted,
    /// Its caller stopped before it was exhausted or had failed.
    ClosedEarly,
    /// A page of it could not be read, or a root of one not published.
    Failed(ActivityFailure<'a>),
}

/// A page of a stream is about to be read, and nothing has been acquired for
/// it.
#[derive(Debug)]
pub struct StreamPageStarted {
    pub(super) envelope: Envelope,
}

/// A page of a stream was read, and none of its roots is published. A root that
/// then fails is the stream's own failure.
#[derive(Debug)]
pub struct StreamPageFinished<'a> {
    pub(super) envelope: Envelope,
    pub(super) outcome: StreamPageOutcome<'a>,
}

impl<'a> StreamPageFinished<'a> {
    #[must_use]
    pub fn outcome(&self) -> StreamPageOutcome<'a> {
        self.outcome
    }
}

#[derive(Debug, Clone, Copy)]
pub enum StreamPageOutcome<'a> {
    Completed,
    Failed(ActivityFailure<'a>),
}

/// A connection is about to be asked for.
#[derive(Debug)]
pub struct ConnectionAcquisitionStarted {
    pub(super) envelope: Envelope,
    pub(super) policy: Option<ReadPolicy>,
}

impl ConnectionAcquisitionStarted {
    /// The policy the connection is requested under, none for a key
    /// reservation's.
    #[must_use]
    pub fn policy(&self) -> Option<ReadPolicy> {
        self.policy
    }
}

/// A connection was granted, or none was.
#[derive(Debug)]
pub struct ConnectionAcquisitionFinished<'a> {
    pub(super) envelope: Envelope,
    pub(super) duration: Duration,
    pub(super) outcome: ConnectionAcquisitionOutcome<'a>,
}

impl<'a> ConnectionAcquisitionFinished<'a> {
    /// How long the adapter took to answer, cleaning up after a failure
    /// included.
    #[must_use]
    pub fn duration(&self) -> Duration {
        self.duration
    }

    #[must_use]
    pub fn outcome(&self) -> ConnectionAcquisitionOutcome<'a> {
        self.outcome
    }
}

#[derive(Debug, Clone, Copy)]
pub enum ConnectionAcquisitionOutcome<'a> {
    Acquired(RouteSelection),
    Failed(ConnectionAcquisitionFailure<'a>),
}

/// An acquisition that granted no connection. No Release follows it.
#[derive(Debug, Clone, Copy)]
pub struct ConnectionAcquisitionFailure<'a> {
    pub(super) reason: ConnectionAcquisitionReason,
    pub(super) diagnostic: &'a FailureDiagnostic,
    pub(super) cleanup: Option<&'a ConnectionReleaseOutcome>,
    pub(super) selection: Option<RouteSelection>,
}

impl<'a> ConnectionAcquisitionFailure<'a> {
    /// Why no connection was granted,
    /// [`ConnectionAcquisitionReason::PreparationFailed`] for a failure that
    /// names no reason and for an acquisition dropped before it was answered.
    #[must_use]
    pub fn reason(&self) -> ConnectionAcquisitionReason {
        self.reason
    }

    /// The failure, which is always the acquisition's own.
    #[must_use]
    pub fn diagnostic(&self) -> &'a FailureDiagnostic {
        self.diagnostic
    }

    /// What releasing the connection the acquisition had taken established,
    /// where it had taken one.
    #[must_use]
    pub fn cleanup(&self) -> Option<&'a ConnectionReleaseOutcome> {
        self.cleanup
    }

    /// The route the acquisition ended on, unknown for one dropped before it
    /// was answered.
    #[must_use]
    pub fn selection(&self) -> Option<RouteSelection> {
        self.selection
    }
}

/// A connection is about to be given back.
#[derive(Debug)]
pub struct ConnectionReleaseStarted {
    pub(super) envelope: Envelope,
}

/// A connection was given back, or its release is no longer awaited.
#[derive(Debug)]
pub struct ConnectionReleaseFinished<'a> {
    pub(super) envelope: Envelope,
    pub(super) duration: Duration,
    pub(super) hold_duration: Duration,
    pub(super) cleanup: &'a ConnectionReleaseOutcome,
}

impl<'a> ConnectionReleaseFinished<'a> {
    /// How long giving the connection back took.
    #[must_use]
    pub fn duration(&self) -> Duration {
        self.duration
    }

    /// How long the operation held the connection, to the end of the release.
    /// It starts at the acquisition's answer, or for a transaction's connection
    /// as its transaction is about to begin, so that the acquisition and the
    /// hold both span the beginning.
    #[must_use]
    pub fn hold_duration(&self) -> Duration {
        self.hold_duration
    }

    /// What the release established. It never changes the operation's outcome.
    #[must_use]
    pub fn cleanup(&self) -> &'a ConnectionReleaseOutcome {
        self.cleanup
    }
}
