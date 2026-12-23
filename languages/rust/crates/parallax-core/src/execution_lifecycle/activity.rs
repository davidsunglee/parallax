use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};

use super::diagnostic::{DatabaseFailureDiagnostic, FailureDiagnostic};
use super::dispatcher::{Attribution, Delivery, ObservedRoot};
use super::event::{
    AcquisitionFailure, AcquisitionFinished, AcquisitionOutcome, AcquisitionStarted,
    ActivityFailure, DatabaseCallFinished, DatabaseCallKind, DatabaseCallOutcome,
    DatabaseCallStarted, Envelope, ExecutionEvent, ReadFinished, ReadOutcome, ReadPurpose,
    ReadStarted, ReleaseFinished, ReleaseStarted,
};
use crate::error::{Error, ErrorKind, FailureId};
use crate::model::EntityIdentity;
use crate::port::{
    AcquisitionReason, CleanupCode, CleanupOccasion, PendingRelease, ReadPolicy, ReleaseOutcome,
    ResourceReportSink, ResultSet, RouteSelection, Statement,
};
use crate::provenance::Edition;

#[expect(
    clippy::disallowed_methods,
    reason = "the one clock of lifecycle durations, which only a live handler has read"
)]
fn lifecycle_clock() -> Instant {
    Instant::now()
}

/// Time around one call of the port. It ends when the call answers, before
/// anything is made of the answer.
struct Timing {
    started: Instant,
    ended: Option<Instant>,
}

impl Timing {
    fn start() -> Self {
        Self {
            started: lifecycle_clock(),
            ended: None,
        }
    }

    fn end(&mut self) -> Instant {
        *self.ended.get_or_insert_with(lifecycle_clock)
    }

    /// How long it took and when it ended, unless no handler of `root` is
    /// left, for whom no clock is read. It is asked before the root's turn to
    /// deliver, since waiting on that is no part of the time.
    fn measured_for(&mut self, root: &ObservedRoot) -> Option<(Duration, Instant)> {
        root.is_live().then(|| {
            let ended = self.end();
            (ended - self.started, ended)
        })
    }
}

/// How an activity ended.
#[derive(Clone, Copy)]
enum Ending<'e, T> {
    Completed(T),
    Failed(&'e Error),
    /// Its future was dropped before it ended.
    Dropped,
}

/// What a dropped operation failed with, so far as its events say.
fn abandoned() -> Error {
    Error::new(
        ErrorKind::Usage,
        "read-abandoned",
        "the read was dropped before it finished",
    )
}

/// A started activity of a root some handler is live on.
#[derive(Clone)]
struct ObservedActivity {
    root: Arc<ObservedRoot>,
    id: u64,
    parent: Option<u64>,
}

/// An activity finishing now, which holds its root's turn to deliver.
struct Finishing<'a> {
    activity: &'a ObservedActivity,
    delivery: Delivery<'a>,
    held: Option<Attribution>,
}

/// A failure as the activity it ended reports it.
struct AttributedFailure {
    diagnostic: Arc<FailureDiagnostic>,
    cause: Option<u64>,
}

impl AttributedFailure {
    fn as_failure(&self) -> ActivityFailure<'_> {
        match self.cause {
            None => ActivityFailure::Direct(&self.diagnostic),
            Some(cause_activity_id) => ActivityFailure::Caused {
                diagnostic: &self.diagnostic,
                cause_activity_id,
            },
        }
    }
}

impl ObservedActivity {
    /// Starts an activity under `parent`, unless no handler is left once its
    /// Started is delivered.
    fn start<'e>(
        root: &Arc<ObservedRoot>,
        parent: Option<u64>,
        event: impl FnOnce(Envelope) -> ExecutionEvent<'e>,
    ) -> Option<Self> {
        let mut delivery = root.delivery()?;
        let id = delivery.start(1);
        delivery.open(id);
        delivery.deliver((id, parent), event, &mut false);
        root.is_live().then(|| Self {
            root: Arc::clone(root),
            id,
            parent,
        })
    }

    fn start_child<'e>(&self, event: impl FnOnce(Envelope) -> ExecutionEvent<'e>) -> Option<Self> {
        Self::start(&self.root, Some(self.id), event)
    }

    fn finishing(&self) -> Option<Finishing<'_>> {
        let mut delivery = self.root.delivery()?;
        let held = delivery.close(self.id);
        Some(Finishing {
            activity: self,
            delivery,
            held,
        })
    }

    fn finish_read(&self, ending: Ending<'_, ()>) {
        let Some(mut finishing) = self.finishing() else {
            return;
        };
        let ended = finishing.attributed(ending);
        let outcome = match &ended {
            Ok(()) => ReadOutcome::Completed,
            Err(failure) => ReadOutcome::Failed(failure.as_failure()),
        };
        finishing.deliver(
            |envelope| ExecutionEvent::ReadFinished(ReadFinished { envelope, outcome }),
            &mut false,
        );
    }
}

impl Finishing<'_> {
    /// What `ending` completed with, or its failure, which the activity's
    /// parent then holds. The failure is a child's where this activity holds
    /// that same one, and a dropped activity's is whichever it holds.
    fn attributed<T>(&mut self, ending: Ending<'_, T>) -> Result<T, AttributedFailure> {
        let (failure, attributed) = match (ending, self.held.take()) {
            (Ending::Completed(completed), _) => return Ok(completed),
            (Ending::Failed(failure), Some(held)) if failure.failure_id() == held.failure => {
                Self::caused(held)
            }
            (Ending::Failed(failure), _) => Self::direct(failure),
            (Ending::Dropped, Some(held)) => Self::caused(held),
            (Ending::Dropped, None) => Self::direct(&abandoned()),
        };
        self.delivery.hold(
            self.activity.parent,
            Attribution {
                failure,
                child: self.activity.id,
                diagnostic: Arc::clone(&attributed.diagnostic),
            },
        );
        Err(attributed)
    }

    fn caused(held: Attribution) -> (FailureId, AttributedFailure) {
        let attributed = AttributedFailure {
            diagnostic: held.diagnostic,
            cause: Some(held.child),
        };
        (held.failure, attributed)
    }

    fn direct(failure: &Error) -> (FailureId, AttributedFailure) {
        let attributed = AttributedFailure {
            diagnostic: Arc::new(FailureDiagnostic::of(failure)),
            cause: None,
        };
        (failure.failure_id(), attributed)
    }

    fn deliver<'e>(
        mut self,
        event: impl FnOnce(Envelope) -> ExecutionEvent<'e>,
        received: &mut bool,
    ) {
        let correlation = (self.activity.id, self.activity.parent);
        self.delivery.deliver(correlation, event, received);
    }
}

/// A Read, which finishes once: with its result, or as abandoned where it is
/// dropped. It is empty where nobody observes it, as every handle here is.
pub(crate) struct ReadActivity(Option<ObservedActivity>);

impl ReadActivity {
    pub(crate) const fn unobserved() -> Self {
        Self(None)
    }

    pub(super) fn root(
        root: &Arc<ObservedRoot>,
        target: &EntityIdentity,
        purpose: ReadPurpose,
        edition: &Edition,
    ) -> Self {
        Self(ObservedActivity::start(root, None, |envelope| {
            ExecutionEvent::ReadStarted(ReadStarted {
                envelope,
                target,
                purpose,
                edition: Some(edition),
            })
        }))
    }

    /// What the Read's Database Calls run under.
    pub(crate) fn call_parent(&self) -> CallParent<'_> {
        CallParent(self.0.as_ref())
    }

    /// What the Read's connection is acquired and released under.
    pub(crate) fn connection_owner(&self) -> ConnectionOwner {
        ConnectionOwner(self.0.clone())
    }

    pub(crate) fn finished<T>(mut self, result: &Result<T, Error>) {
        if let Some(read) = self.0.take() {
            read.finish_read(match result {
                Ok(_) => Ending::Completed(()),
                Err(failure) => Ending::Failed(failure),
            });
        }
    }
}

impl Drop for ReadActivity {
    fn drop(&mut self) {
        if let Some(read) = self.0.take() {
            read.finish_read(Ending::Dropped);
        }
    }
}

/// What a Database Call runs under.
#[derive(Clone, Copy)]
pub(crate) struct CallParent<'r>(Option<&'r ObservedActivity>);

impl<'r> CallParent<'r> {
    pub(crate) const fn unobserved() -> Self {
        Self(None)
    }

    /// Starts one Database Call per statement of a read pipeline, each reading
    /// the entity `target` names for its index. They finish together.
    pub(crate) fn pipeline<'m>(
        self,
        statements: &'r [Statement],
        target: impl Fn(usize) -> &'m EntityIdentity,
    ) -> PipelineActivity<'r> {
        PipelineActivity(
            self.0
                .and_then(|parent| ObservedPipeline::start(parent, statements, target)),
        )
    }
}

/// The Database Calls of one read pipeline.
pub(crate) struct PipelineActivity<'r>(Option<ObservedPipeline<'r>>);

/// The calls are numbered one after the other from `first`, so they need no
/// entry of their own however many they are.
struct ObservedPipeline<'r> {
    parent: &'r ObservedActivity,
    statements: &'r [Statement],
    first: u64,
    timing: Timing,
}

impl PipelineActivity<'_> {
    /// Marks the moment the port answered.
    pub(crate) fn answered(&mut self) {
        if let Some(calls) = &mut self.0 {
            calls.timing.end();
        }
    }

    /// Finishes each call with its own answer, or every one with the
    /// pipeline's failure.
    pub(crate) fn finished(mut self, result: &Result<Vec<Box<dyn ResultSet>>, Error>) {
        if let Some(calls) = self.0.take() {
            calls.finish(result.as_deref());
        }
    }
}

impl Drop for PipelineActivity<'_> {
    fn drop(&mut self) {
        if let Some(calls) = self.0.take() {
            calls.finish(Err(&abandoned()));
        }
    }
}

impl<'r> ObservedPipeline<'r> {
    fn start<'m>(
        parent: &'r ObservedActivity,
        statements: &'r [Statement],
        target: impl Fn(usize) -> &'m EntityIdentity,
    ) -> Option<Self> {
        let mut delivery = parent.root.delivery()?;
        let first = delivery.start(statements.len());
        for ((index, statement), call) in statements.iter().enumerate().zip(first..) {
            let started = |envelope| {
                ExecutionEvent::DatabaseCallStarted(DatabaseCallStarted {
                    envelope,
                    target: target(index),
                    kind: DatabaseCallKind::Read,
                    statement,
                })
            };
            delivery.deliver((call, Some(parent.id)), started, &mut false);
        }
        drop(delivery);
        parent.root.is_live().then(|| Self {
            parent,
            statements,
            first,
            timing: Timing::start(),
        })
    }

    fn finish(mut self, answered: Result<&[Box<dyn ResultSet>], &Error>) {
        let measured = self.timing.measured_for(&self.parent.root);
        let Some(((duration, _), mut delivery)) = measured.zip(self.parent.root.delivery()) else {
            return;
        };
        let answered = answered.map_err(|failure| {
            let diagnostic = Arc::new(FailureDiagnostic::of(failure));
            (failure, diagnostic)
        });
        let mut last = self.first;
        for ((index, statement), call) in self.statements.iter().enumerate().zip(self.first..) {
            let outcome = match &answered {
                Ok(answers) => DatabaseCallOutcome::ReadCompleted {
                    returned_rows: answers[index].len() as u64,
                },
                Err((failure, diagnostic)) => DatabaseCallOutcome::Failed(
                    DatabaseFailureDiagnostic::new(diagnostic, failure.as_database_error()),
                ),
            };
            let finished = |envelope| {
                ExecutionEvent::DatabaseCallFinished(DatabaseCallFinished {
                    envelope,
                    statement,
                    duration,
                    shared_timing_id: Some(self.first),
                    outcome,
                })
            };
            delivery.deliver((call, Some(self.parent.id)), finished, &mut false);
            last = call;
        }
        if let Err((failure, diagnostic)) = answered {
            delivery.hold(
                Some(self.parent.id),
                Attribution {
                    failure: failure.failure_id(),
                    child: last,
                    diagnostic,
                },
            );
        }
    }
}

/// What releasing a connection established. Where it is dropped before a
/// handler returned from an event carrying it, it goes to the sink.
struct CleanupFact<'f> {
    release: Option<&'f ReleaseOutcome>,
    sink: &'f ResourceReportSink,
    received: bool,
}

impl<'f> CleanupFact<'f> {
    fn new(release: Option<&'f ReleaseOutcome>, sink: &'f ResourceReportSink) -> Self {
        Self {
            release,
            sink,
            received: false,
        }
    }
}

impl Drop for CleanupFact<'_> {
    fn drop(&mut self) {
        if let Some(release) = self.release.filter(|_| !self.received) {
            self.sink
                .report_cleanup(CleanupOccasion::Operation, release);
        }
    }
}

/// What a connection is acquired and released under.
pub(crate) struct ConnectionOwner(Option<ObservedActivity>);

impl ConnectionOwner {
    pub(crate) const fn unobserved() -> Self {
        Self(None)
    }

    /// Starts acquiring a connection requested under `policy`. What releasing
    /// one meets goes to `sink` where no handler receives it.
    pub(crate) fn acquisition(
        self,
        policy: Option<ReadPolicy>,
        sink: &ResourceReportSink,
    ) -> AcquisitionActivity {
        let observed = self.0.and_then(|owner| {
            let activity = owner.start_child(|envelope| {
                ExecutionEvent::AcquisitionStarted(AcquisitionStarted { envelope, policy })
            })?;
            Some(ObservedAcquisition {
                activity,
                owner,
                timing: Timing::start(),
            })
        });
        AcquisitionActivity {
            observed,
            sink: sink.clone(),
        }
    }
}

/// An acquisition under way.
pub(crate) struct AcquisitionActivity {
    observed: Option<ObservedAcquisition>,
    sink: ResourceReportSink,
}

struct ObservedAcquisition {
    activity: ObservedActivity,
    owner: ObservedActivity,
    timing: Timing,
}

/// What an acquisition that granted nothing came to.
pub(crate) struct Unacquired {
    pub(crate) reason: AcquisitionReason,
    /// What releasing the connection it had taken established.
    pub(crate) release: Option<ReleaseOutcome>,
    pub(crate) selection: RouteSelection,
}

impl AcquisitionActivity {
    /// Marks the moment the port answered.
    pub(crate) fn answered(&mut self) {
        if let Some(acquisition) = &mut self.observed {
            acquisition.timing.end();
        }
    }

    /// The hold of the connection it was granted, from when the port answered.
    /// A lease takes it before the acquisition finishes, so that a handler
    /// panicking on that still has the connection released.
    pub(crate) fn hold(&mut self) -> ConnectionHold {
        ConnectionHold(self.observed.as_mut().map(|acquisition| ObservedHold {
            owner: acquisition.owner.clone(),
            since: acquisition.timing.end(),
            sink: self.sink.clone(),
        }))
    }

    /// Finishes with a connection granted on `selection`.
    pub(crate) fn acquired(mut self, selection: RouteSelection) {
        if let Some(mut acquisition) = self.observed.take() {
            acquisition.finish(Ending::Completed(selection), None, &mut false);
        }
    }

    /// Finishes with no connection granted because of `failure`. The release
    /// it ran goes to a handler or to the sink.
    pub(crate) fn failed(mut self, failure: &Error, unacquired: &Unacquired) {
        let mut cleanup = CleanupFact::new(unacquired.release.as_ref(), &self.sink);
        if let Some(mut acquisition) = self.observed.take() {
            acquisition.finish(
                Ending::Failed(failure),
                Some(unacquired),
                &mut cleanup.received,
            );
        }
    }
}

impl Drop for AcquisitionActivity {
    fn drop(&mut self) {
        if let Some(mut acquisition) = self.observed.take() {
            acquisition.finish(Ending::Dropped, None, &mut false);
        }
    }
}

impl ObservedAcquisition {
    fn finish(
        &mut self,
        ending: Ending<'_, RouteSelection>,
        unacquired: Option<&Unacquired>,
        received: &mut bool,
    ) {
        let measured = self.timing.measured_for(&self.activity.root);
        let Some(((duration, _), mut finishing)) = measured.zip(self.activity.finishing()) else {
            return;
        };
        let ended = finishing.attributed(ending);
        let outcome = match &ended {
            Ok(selection) => AcquisitionOutcome::Acquired(*selection),
            Err(failure) => AcquisitionOutcome::Failed(AcquisitionFailure {
                reason: unacquired.map_or(AcquisitionReason::PreparationFailed, |unacquired| {
                    unacquired.reason
                }),
                diagnostic: &failure.diagnostic,
                cleanup: unacquired.and_then(|unacquired| unacquired.release.as_ref()),
                selection: unacquired.map(|unacquired| unacquired.selection),
            }),
        };
        finishing.deliver(
            |envelope| {
                ExecutionEvent::AcquisitionFinished(AcquisitionFinished {
                    envelope,
                    duration,
                    outcome,
                })
            },
            received,
        );
    }
}

/// A granted connection's hold, from when the port answered its acquisition.
pub(crate) struct ConnectionHold(Option<ObservedHold>);

struct ObservedHold {
    owner: ObservedActivity,
    since: Instant,
    sink: ResourceReportSink,
}

impl ConnectionHold {
    pub(crate) const fn unobserved() -> Self {
        Self(None)
    }

    /// Ends the hold by giving the connection back as `release` does, which
    /// starts now. Only a release some handler is told of is waited on.
    pub(crate) fn release(self, release: impl FnOnce() -> PendingRelease) -> ReleaseActivity {
        let observed = self.0.and_then(|hold| {
            let activity = hold.owner.start_child(|envelope| {
                ExecutionEvent::ReleaseStarted(ReleaseStarted { envelope })
            })?;
            Some((activity, hold))
        });
        let Some((activity, ObservedHold { since, sink, .. })) = observed else {
            drop(release());
            return ReleaseActivity(None);
        };
        ReleaseActivity(Some(ObservedRelease {
            activity,
            since,
            sink,
            timing: Timing::start(),
            pending: release(),
        }))
    }
}

/// A release under way, which awaiting finishes with its outcome. Dropping it
/// first finishes it with the outcome already there, or as not awaited.
#[must_use = "an observed release is awaited"]
pub(crate) struct ReleaseActivity(Option<ObservedRelease>);

struct ObservedRelease {
    activity: ObservedActivity,
    since: Instant,
    sink: ResourceReportSink,
    timing: Timing,
    pending: PendingRelease,
}

impl Future for ReleaseActivity {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<()> {
        if let Some(mut release) = self.0.take() {
            let Poll::Ready(outcome) = Pin::new(&mut release.pending).poll(context) else {
                self.0 = Some(release);
                return Poll::Pending;
            };
            release.finish(&outcome);
        }
        Poll::Ready(())
    }
}

impl Drop for ReleaseActivity {
    fn drop(&mut self) {
        if let Some(mut release) = self.0.take() {
            let mut context = Context::from_waker(Waker::noop());
            let outcome = match Pin::new(&mut release.pending).poll(&mut context) {
                Poll::Ready(outcome) => outcome,
                Poll::Pending => ReleaseOutcome::unconfirmed(CleanupCode::NotAwaited.into()),
            };
            release.finish(&outcome);
        }
    }
}

impl ObservedRelease {
    fn finish(mut self, outcome: &ReleaseOutcome) {
        let mut cleanup = CleanupFact::new(Some(outcome), &self.sink);
        let measured = self.timing.measured_for(&self.activity.root);
        if let Some(((duration, ended), finishing)) = measured.zip(self.activity.finishing()) {
            let hold_duration = ended - self.since;
            finishing.deliver(
                |envelope| {
                    ExecutionEvent::ReleaseFinished(ReleaseFinished {
                        envelope,
                        duration,
                        hold_duration,
                        cleanup: outcome,
                    })
                },
                &mut cleanup.received,
            );
        }
    }
}
