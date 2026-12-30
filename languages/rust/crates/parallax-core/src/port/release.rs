//! What releasing a connection establishes, and how it reaches whoever awaits
//! it, or the restricted reports where nobody does.

use std::error::Error;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, Waker};

use super::{CleanupOccasion, PortError, ResourceReportSink};

/// What releasing a connection established, and the conditions it met on the
/// way, in the order it met them.
#[derive(Debug, Clone)]
pub struct ConnectionReleaseOutcome {
    disposition: ConnectionReleaseDisposition,
    issues: Vec<CleanupIssue>,
}

impl ConnectionReleaseOutcome {
    #[must_use]
    pub const fn returned() -> Self {
        Self {
            disposition: ConnectionReleaseDisposition::Returned,
            issues: Vec::new(),
        }
    }

    /// The outcome of a connection disposed of because of `issue`.
    #[must_use]
    pub fn invalidated(issue: CleanupIssue) -> Self {
        Self {
            disposition: ConnectionReleaseDisposition::Invalidated,
            issues: vec![issue],
        }
    }

    /// The outcome of a release that `issue` left unknown.
    #[must_use]
    pub fn unconfirmed(issue: CleanupIssue) -> Self {
        Self {
            disposition: ConnectionReleaseDisposition::Unconfirmed,
            issues: vec![issue],
        }
    }

    /// The outcome with `issue`, met after those it already states.
    #[must_use]
    pub fn with_issue(mut self, issue: CleanupIssue) -> Self {
        self.issues.push(issue);
        self
    }

    #[must_use]
    pub fn disposition(&self) -> ConnectionReleaseDisposition {
        self.disposition
    }

    /// The conditions met, which an unconfirmed release always states one of.
    #[must_use]
    pub fn issues(&self) -> &[CleanupIssue] {
        &self.issues
    }

    /// The code of each condition met that is a problem, in the order met.
    /// [`CleanupCode::NotAwaited`] is none.
    pub fn problems(&self) -> impl Iterator<Item = CleanupCode> {
        let codes = self.issues.iter().map(CleanupIssue::code);
        codes.filter(|code| *code != CleanupCode::NotAwaited)
    }
}

/// How a release ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConnectionReleaseDisposition {
    /// The handoff completed. Whether the pool keeps the connection is its
    /// own concern.
    Returned,
    /// The connection was disposed of before it was handed back.
    Invalidated,
    /// Whether the connection was disposed of, or its place in the pool given
    /// back, is not known.
    Unconfirmed,
}

impl ConnectionReleaseDisposition {
    /// The disposition as `m-execution-lifecycle` spells it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Returned => "returned",
            Self::Invalidated => "invalidated",
            Self::Unconfirmed => "release-unconfirmed",
        }
    }
}

/// One condition a release met.
#[derive(Debug, Clone)]
pub struct CleanupIssue {
    code: CleanupCode,
    cause: Option<Arc<dyn Error + Send + Sync>>,
}

impl CleanupIssue {
    #[must_use]
    pub fn caused_by(self, cause: Arc<dyn Error + Send + Sync>) -> Self {
        Self {
            cause: Some(cause),
            ..self
        }
    }

    #[must_use]
    pub fn code(&self) -> CleanupCode {
        self.code
    }

    /// The adapter's own error, where one reported the condition. It may hold
    /// the server's text, so no [`ResourceReport`](super::ResourceReport)
    /// carries it.
    #[must_use]
    pub fn cause(&self) -> Option<&(dyn Error + Send + Sync + 'static)> {
        self.cause.as_deref()
    }
}

impl From<CleanupCode> for CleanupIssue {
    /// The condition alone, which no error reported.
    fn from(code: CleanupCode) -> Self {
        Self { code, cause: None }
    }
}

/// A step of a release, in the order the steps run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CleanupPhase {
    Inspect,
    Restore,
    Dispose,
    Return,
}

impl CleanupPhase {
    /// The phase as `m-db-port` spells it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Inspect => "inspect",
            Self::Restore => "restore",
            Self::Dispose => "dispose",
            Self::Return => "return",
        }
    }
}

/// The classification of a condition a release met.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CleanupCode {
    /// The session's state could not be read, as when the session had ended.
    StateUnreadable,
    /// The session was not idle, as when its transaction was still open.
    NotIdle,
    /// Execution left the session in a state nothing may reuse, such as a
    /// statement abandoned while it ran.
    Suspect,
    /// The principal's authorization could not be withdrawn.
    AuthorizationRestoreFailed,
    /// The connection could not be closed.
    CloseFailed,
    /// The connection's place in the pool was not seen to be given back.
    HandoffFailed,
    /// The operation was abandoned while its release ran. Nothing has gone
    /// wrong.
    NotAwaited,
}

impl CleanupCode {
    /// The code as `m-db-port` spells it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::StateUnreadable => "state-unreadable",
            Self::NotIdle => "not-idle",
            Self::Suspect => "suspect",
            Self::AuthorizationRestoreFailed => "authorization-restore-failed",
            Self::CloseFailed => "close-failed",
            Self::HandoffFailed => "handoff-failed",
            Self::NotAwaited => "not-awaited",
        }
    }

    /// The one step that meets the condition.
    #[must_use]
    pub const fn phase(self) -> CleanupPhase {
        match self {
            Self::StateUnreadable | Self::NotIdle | Self::Suspect | Self::NotAwaited => {
                CleanupPhase::Inspect
            }
            Self::AuthorizationRestoreFailed => CleanupPhase::Restore,
            Self::CloseFailed => CleanupPhase::Dispose,
            Self::HandoffFailed => CleanupPhase::Return,
        }
    }
}

/// How a transaction ended, and the release its ending started.
#[derive(Debug)]
#[must_use]
pub struct EndedTransaction {
    pub result: Result<(), PortError>,
    pub release: PendingConnectionRelease,
}

/// The future of a transaction's ending, which reports a failure beside the
/// release.
pub type EndingFuture = Pin<Box<dyn Future<Output = EndedTransaction> + Send>>;

/// The outcome of a release under way, which awaiting it answers. Dropping it
/// unanswered leaves the release running and has the issues it meets reported
/// to the sink it was made with, at once where it has already settled.
pub struct PendingConnectionRelease(Progress);

enum Progress {
    Settled(ConnectionReleaseOutcome, ResourceReportSink),
    Running(Arc<SettlementSlot>),
    Answered,
}

impl PendingConnectionRelease {
    /// A release already complete.
    #[must_use]
    pub fn settled(outcome: ConnectionReleaseOutcome, sink: &ResourceReportSink) -> Self {
        Self(Progress::Settled(outcome, sink.clone()))
    }

    /// A release still to complete, and the end that settles it.
    #[must_use]
    pub fn running(sink: &ResourceReportSink) -> (ConnectionReleaseSettlement, Self) {
        let slot = Arc::new(SettlementSlot {
            state: Mutex::new(SlotState::Awaited(None)),
            sink: sink.clone(),
        });
        (
            ConnectionReleaseSettlement {
                slot: Arc::clone(&slot),
                outcome: None,
            },
            Self(Progress::Running(slot)),
        )
    }
}

impl Future for PendingConnectionRelease {
    type Output = ConnectionReleaseOutcome;

    /// # Panics
    ///
    /// When polled after it answered.
    fn poll(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<ConnectionReleaseOutcome> {
        let progress = &mut self.get_mut().0;
        match std::mem::replace(progress, Progress::Answered) {
            Progress::Settled(outcome, _) => Poll::Ready(outcome),
            Progress::Running(slot) => {
                let answered = slot.poll(context);
                if answered.is_pending() {
                    *progress = Progress::Running(slot);
                }
                answered
            }
            Progress::Answered => unreachable!("a release answers its outcome once"),
        }
    }
}

impl Drop for PendingConnectionRelease {
    fn drop(&mut self) {
        match &self.0 {
            Progress::Settled(outcome, sink) => {
                sink.report_cleanup(CleanupOccasion::Operation, outcome);
            }
            Progress::Running(slot) => slot.abandon(),
            Progress::Answered => {}
        }
    }
}

impl fmt::Debug for PendingConnectionRelease {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("PendingConnectionRelease(..)")
    }
}

/// The end of a running release that settles it. Dropping it unsettled settles
/// the release as unconfirmed, its handoff failed.
///
/// Settling may call an application's observer, so an adapter settles once it
/// has let go of every lock of its own.
pub struct ConnectionReleaseSettlement {
    slot: Arc<SettlementSlot>,
    outcome: Option<ConnectionReleaseOutcome>,
}

impl ConnectionReleaseSettlement {
    pub fn settle(mut self, outcome: ConnectionReleaseOutcome) {
        self.outcome = Some(outcome);
    }
}

impl Drop for ConnectionReleaseSettlement {
    fn drop(&mut self) {
        let outcome = self.outcome.take();
        self.slot.settle(outcome.unwrap_or_else(|| {
            ConnectionReleaseOutcome::unconfirmed(CleanupCode::HandoffFailed.into())
        }));
    }
}

impl fmt::Debug for ConnectionReleaseSettlement {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("ConnectionReleaseSettlement(..)")
    }
}

/// Where a running release's two ends meet. Whichever acts second passes the
/// outcome on, so it goes to the awaiter or to the sink and never to both.
struct SettlementSlot {
    state: Mutex<SlotState>,
    sink: ResourceReportSink,
}

enum SlotState {
    /// Unsettled, with the task last seen awaiting it.
    Awaited(Option<Waker>),
    Settled(ConnectionReleaseOutcome),
    /// Answered, or dropped before it was: nobody awaits it any more.
    Unawaited,
}

impl SettlementSlot {
    fn state(&self) -> MutexGuard<'_, SlotState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn replace(&self, state: SlotState) -> SlotState {
        std::mem::replace(&mut *self.state(), state)
    }

    fn poll(&self, context: &Context<'_>) -> Poll<ConnectionReleaseOutcome> {
        let mut state = self.state();
        match std::mem::replace(&mut *state, SlotState::Unawaited) {
            SlotState::Settled(outcome) => Poll::Ready(outcome),
            SlotState::Awaited(_) | SlotState::Unawaited => {
                *state = SlotState::Awaited(Some(context.waker().clone()));
                Poll::Pending
            }
        }
    }

    fn settle(&self, outcome: ConnectionReleaseOutcome) {
        let mut state = self.state();
        if matches!(*state, SlotState::Unawaited) {
            drop(state);
            self.sink
                .report_cleanup(CleanupOccasion::Operation, &outcome);
            return;
        }
        let awaited = std::mem::replace(&mut *state, SlotState::Settled(outcome));
        drop(state);
        if let SlotState::Awaited(Some(waker)) = awaited {
            waker.wake();
        }
    }

    fn abandon(&self) {
        if let SlotState::Settled(outcome) = self.replace(SlotState::Unawaited) {
            self.sink
                .report_cleanup(CleanupOccasion::Operation, &outcome);
        }
    }
}
