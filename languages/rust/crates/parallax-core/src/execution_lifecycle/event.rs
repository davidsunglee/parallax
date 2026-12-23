use std::time::Duration;

use super::diagnostic::{DatabaseFailureDiagnostic, FailureDiagnostic};
use super::provider::ExecutionId;
use crate::model::EntityIdentity;
use crate::port::{AcquisitionReason, ReadPolicy, ReleaseOutcome, RouteSelection, Statement};
use crate::provenance::Edition;

/// A transition of one activity of a root execution: it started, or it
/// finished. What it refers to is lent for the call that delivers it.
#[derive(Debug)]
pub enum ExecutionEvent<'a> {
    ReadStarted(ReadStarted<'a>),
    ReadFinished(ReadFinished<'a>),
    DatabaseCallStarted(DatabaseCallStarted<'a>),
    DatabaseCallFinished(DatabaseCallFinished<'a>),
    AcquisitionStarted(AcquisitionStarted),
    AcquisitionFinished(AcquisitionFinished<'a>),
    ReleaseStarted(ReleaseStarted),
    ReleaseFinished(ReleaseFinished<'a>),
}

impl ExecutionEvent<'_> {
    fn envelope(&self) -> &Envelope {
        match self {
            Self::ReadStarted(event) => &event.envelope,
            Self::ReadFinished(event) => &event.envelope,
            Self::DatabaseCallStarted(event) => &event.envelope,
            Self::DatabaseCallFinished(event) => &event.envelope,
            Self::AcquisitionStarted(event) => &event.envelope,
            Self::AcquisitionFinished(event) => &event.envelope,
            Self::ReleaseStarted(event) => &event.envelope,
            Self::ReleaseFinished(event) => &event.envelope,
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

/// What a Read is for.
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
    pub(super) edition: Option<&'a Edition>,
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
    pub fn edition(&self) -> Option<&'a Edition> {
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
    /// The call failed, or the invocation that carried it did, which says of
    /// no one statement that it was the one to fail.
    Failed(DatabaseFailureDiagnostic<'a>),
}

/// A connection is about to be asked for.
#[derive(Debug)]
pub struct AcquisitionStarted {
    pub(super) envelope: Envelope,
    pub(super) policy: Option<ReadPolicy>,
}

impl AcquisitionStarted {
    /// The policy the connection is requested under, none for a key
    /// reservation's.
    #[must_use]
    pub fn policy(&self) -> Option<ReadPolicy> {
        self.policy
    }
}

/// A connection was granted, or none was.
#[derive(Debug)]
pub struct AcquisitionFinished<'a> {
    pub(super) envelope: Envelope,
    pub(super) duration: Duration,
    pub(super) outcome: AcquisitionOutcome<'a>,
}

impl<'a> AcquisitionFinished<'a> {
    /// How long the adapter took to answer, cleaning up after a failure
    /// included.
    #[must_use]
    pub fn duration(&self) -> Duration {
        self.duration
    }

    #[must_use]
    pub fn outcome(&self) -> AcquisitionOutcome<'a> {
        self.outcome
    }
}

#[derive(Debug, Clone, Copy)]
pub enum AcquisitionOutcome<'a> {
    Acquired(RouteSelection),
    Failed(AcquisitionFailure<'a>),
}

/// An acquisition that granted no connection. No Release follows it.
#[derive(Debug, Clone, Copy)]
pub struct AcquisitionFailure<'a> {
    pub(super) reason: AcquisitionReason,
    pub(super) diagnostic: &'a FailureDiagnostic,
    pub(super) cleanup: Option<&'a ReleaseOutcome>,
    pub(super) selection: Option<RouteSelection>,
}

impl<'a> AcquisitionFailure<'a> {
    /// Why no connection was granted, [`AcquisitionReason::PreparationFailed`]
    /// for a failure that names no reason and for an acquisition dropped
    /// before it was answered.
    #[must_use]
    pub fn reason(&self) -> AcquisitionReason {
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
    pub fn cleanup(&self) -> Option<&'a ReleaseOutcome> {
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
pub struct ReleaseStarted {
    pub(super) envelope: Envelope,
}

/// A connection was given back, or its release is no longer awaited.
#[derive(Debug)]
pub struct ReleaseFinished<'a> {
    pub(super) envelope: Envelope,
    pub(super) duration: Duration,
    pub(super) hold_duration: Duration,
    pub(super) cleanup: &'a ReleaseOutcome,
}

impl<'a> ReleaseFinished<'a> {
    /// How long giving the connection back took.
    #[must_use]
    pub fn duration(&self) -> Duration {
        self.duration
    }

    /// How long the operation held the connection, from the acquisition's
    /// answer to the end of the release.
    #[must_use]
    pub fn hold_duration(&self) -> Duration {
        self.hold_duration
    }

    /// What the release established. It never changes the operation's outcome.
    #[must_use]
    pub fn cleanup(&self) -> &'a ReleaseOutcome {
        self.cleanup
    }
}
