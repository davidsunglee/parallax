use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};

use super::{Ending, ObservedActivity, Timing, lifecycle_clock};
use crate::error::Error;
use crate::execution_lifecycle::event::{
    ConnectionAcquisitionFailure, ConnectionAcquisitionFinished, ConnectionAcquisitionOutcome,
    ConnectionAcquisitionStarted, ConnectionReleaseFinished, ConnectionReleaseStarted,
    ExecutionEvent,
};
use crate::port::{
    CleanupCode, CleanupOccasion, ConnectionAcquisitionReason, ConnectionReleaseOutcome,
    PendingConnectionRelease, PortError, ReadPolicy, ResourceReportSink, RouteSelection,
};

/// What releasing a connection established. Where it is dropped before a
/// handler returned from an event carrying it, it goes to the sink.
struct CleanupFact<'f> {
    release: Option<&'f ConnectionReleaseOutcome>,
    sink: &'f ResourceReportSink,
    received: bool,
}

impl<'f> CleanupFact<'f> {
    fn new(release: Option<&'f ConnectionReleaseOutcome>, sink: &'f ResourceReportSink) -> Self {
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
    pub(super) fn of(activity: Option<&ObservedActivity>) -> Self {
        Self(activity.cloned())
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
                ExecutionEvent::ConnectionAcquisitionStarted(ConnectionAcquisitionStarted {
                    envelope,
                    policy,
                })
            })?;
            Some(ObservedAcquisition {
                activity,
                owner,
                timing: Timing::start(),
                checked_out: CheckoutMark::default(),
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
    checked_out: CheckoutMark,
}

/// When the connection an acquisition grants was last checked out, in
/// nanoseconds after the acquisition's start and one more, zero until it is.
/// The port sets it while its acquisition is borrowed.
#[derive(Default)]
struct CheckoutMark(AtomicU64);

impl CheckoutMark {
    fn set(&self, after: Duration) {
        let nanos = u64::try_from(after.as_nanos()).unwrap_or(u64::MAX - 1);
        self.0.store(nanos.saturating_add(1), Ordering::Relaxed);
    }

    fn after_start(&self) -> Option<Duration> {
        let nanos = self.0.load(Ordering::Relaxed).checked_sub(1)?;
        Some(Duration::from_nanos(nanos))
    }
}

/// What an acquisition that granted nothing came to.
pub(crate) struct Unacquired {
    reason: ConnectionAcquisitionReason,
    /// What releasing the connection it had taken established.
    release: Option<ConnectionReleaseOutcome>,
    selection: RouteSelection,
}

impl Unacquired {
    /// The acquisition that ended on `selection` with `error`, having released
    /// what `release` tells of. Its reason is the error's own where that states
    /// one, and otherwise that preparing the connection failed, as beginning
    /// its transaction may.
    pub(crate) fn of(
        selection: RouteSelection,
        error: &PortError,
        release: Option<ConnectionReleaseOutcome>,
    ) -> Self {
        let reason = match error {
            PortError::Acquisition(refused) => refused.reason(),
            _ => ConnectionAcquisitionReason::PreparationFailed,
        };
        Self {
            reason,
            release,
            selection,
        }
    }
}

impl AcquisitionActivity {
    /// Marks a connection as checked out while its transaction is still to
    /// open. The last one marked is the one granted.
    pub(crate) fn checked_out(&self) {
        if let Some(acquisition) = &self.observed
            && acquisition.activity.root.is_live()
        {
            let after = lifecycle_clock() - acquisition.timing.started;
            acquisition.checked_out.set(after);
        }
    }

    /// Marks the moment the port answered.
    pub(crate) fn answered(&mut self) {
        if let Some(acquisition) = &mut self.observed {
            acquisition.timing.end();
        }
    }

    /// The hold of the connection it was granted, from when that was checked
    /// out, or from when the port answered where that was not said apart. A
    /// lease takes it before the acquisition finishes, so that a handler
    /// panicking on that still has the connection released.
    pub(crate) fn hold(&mut self) -> ConnectionHold {
        ConnectionHold(self.observed.as_mut().map(|acquisition| {
            let since = match acquisition.checked_out.after_start() {
                Some(after) => acquisition.timing.started + after,
                None => acquisition.timing.end(),
            };
            ObservedHold {
                owner: acquisition.owner.clone(),
                since,
                sink: self.sink.clone(),
            }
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
            acquisition.finish(Ending::AsReported, None, &mut false);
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
            Ok(selection) => ConnectionAcquisitionOutcome::Acquired(*selection),
            Err(failure) => ConnectionAcquisitionOutcome::Failed(ConnectionAcquisitionFailure {
                reason: unacquired.map_or(
                    ConnectionAcquisitionReason::PreparationFailed,
                    |unacquired| unacquired.reason,
                ),
                diagnostic: &failure.diagnostic,
                cleanup: unacquired.and_then(|unacquired| unacquired.release.as_ref()),
                selection: unacquired.map(|unacquired| unacquired.selection),
            }),
        };
        finishing.deliver(
            |envelope| {
                ExecutionEvent::ConnectionAcquisitionFinished(ConnectionAcquisitionFinished {
                    envelope,
                    duration,
                    outcome,
                })
            },
            received,
        );
    }
}

/// A granted connection's hold. Dropping it unreleased says that its release is
/// not awaited, for a connection something else already gives back.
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
    pub(crate) fn release(
        mut self,
        release: impl FnOnce() -> PendingConnectionRelease,
    ) -> ReleaseActivity {
        let observed = self.0.take().and_then(ObservedRelease::start);
        let pending = release();
        ReleaseActivity(observed.map(|observed| (observed, pending)))
    }
}

impl Drop for ConnectionHold {
    fn drop(&mut self) {
        if let Some(release) = self.0.take().and_then(ObservedRelease::start) {
            release.finish(&not_awaited());
        }
    }
}

fn not_awaited() -> ConnectionReleaseOutcome {
    ConnectionReleaseOutcome::unconfirmed(CleanupCode::NotAwaited.into())
}

/// A release under way, which awaiting finishes with its outcome, or leaves to
/// the sink once no handler is left to be told of it. Dropping it first
/// finishes it with the outcome already there, or as not awaited.
#[must_use = "an observed release is awaited"]
pub(crate) struct ReleaseActivity(Option<(ObservedRelease, PendingConnectionRelease)>);

struct ObservedRelease {
    activity: ObservedActivity,
    since: Instant,
    sink: ResourceReportSink,
    timing: Timing,
}

impl Future for ReleaseActivity {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<()> {
        if let Some((release, mut pending)) = self.0.take() {
            if let Poll::Ready(outcome) = Pin::new(&mut pending).poll(context) {
                release.finish(&outcome);
            } else if release.activity.poll_unheard(context.waker()).is_pending() {
                self.0 = Some((release, pending));
                return Poll::Pending;
            }
        }
        Poll::Ready(())
    }
}

impl Drop for ReleaseActivity {
    fn drop(&mut self) {
        if let Some((release, mut pending)) = self.0.take() {
            let mut context = Context::from_waker(Waker::noop());
            let outcome = match Pin::new(&mut pending).poll(&mut context) {
                Poll::Ready(outcome) => outcome,
                Poll::Pending => not_awaited(),
            };
            release.finish(&outcome);
        }
    }
}

impl ObservedRelease {
    /// Ends `hold`, unless no handler is left to be told of it.
    fn start(hold: ObservedHold) -> Option<Self> {
        let ObservedHold { owner, since, sink } = hold;
        let activity = owner.start_child(|envelope| {
            ExecutionEvent::ConnectionReleaseStarted(ConnectionReleaseStarted { envelope })
        })?;
        Some(Self {
            activity,
            since,
            sink,
            timing: Timing::start(),
        })
    }

    fn finish(mut self, outcome: &ConnectionReleaseOutcome) {
        let mut cleanup = CleanupFact::new(Some(outcome), &self.sink);
        let measured = self.timing.measured_for(&self.activity.root);
        if let Some(((duration, ended), finishing)) = measured.zip(self.activity.finishing()) {
            let hold_duration = ended - self.since;
            finishing.deliver(
                |envelope| {
                    ExecutionEvent::ConnectionReleaseFinished(ConnectionReleaseFinished {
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
