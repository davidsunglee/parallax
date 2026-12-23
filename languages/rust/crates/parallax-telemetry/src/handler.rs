#[cfg(feature = "metrics")]
use std::sync::Arc;

#[cfg(feature = "metrics")]
use parallax::AcquisitionOutcome;
use parallax::{
    BoxError, DatabaseCallFinished, DatabaseCallStarted, ExecutionEvent, LifecycleHandler,
};

use crate::invocation::OpenInvocation;
#[cfg(feature = "metrics")]
use crate::measurements::{Measurements, PoolKey};
#[cfg(feature = "tracing")]
use crate::trace::{ActivityTrace, RootTrace};

/// What turns one root's events into signals. It keeps an entry for each
/// activity that is open, a Database Call excepted, whose invocation its parent's
/// entry holds.
pub(crate) struct RootHandler {
    open: Vec<OpenActivity>,
    #[cfg(feature = "tracing")]
    trace: Option<RootTrace>,
    #[cfg(feature = "metrics")]
    measurements: Option<Arc<Measurements>>,
}

struct OpenActivity {
    id: u64,
    /// The invocation whose Database Calls run under it. An activity makes one at
    /// a time.
    invocation: Option<OpenInvocation>,
    /// The pool of the connection acquired under it.
    #[cfg(feature = "metrics")]
    pool: PoolKey,
    #[cfg(feature = "tracing")]
    trace: Option<ActivityTrace>,
}

/// The entry of the activity `id` in `open`.
fn entry(open: &mut [OpenActivity], id: Option<u64>) -> Option<&mut OpenActivity> {
    open.iter_mut().find(|activity| Some(activity.id) == id)
}

impl RootHandler {
    /// The handler of a root that some signal is wanted of.
    pub(crate) fn new(
        #[cfg(feature = "tracing")] trace: Option<RootTrace>,
        #[cfg(feature = "metrics")] measurements: Option<Arc<Measurements>>,
    ) -> Option<Self> {
        let wanted = [
            #[cfg(feature = "tracing")]
            trace.is_some(),
            #[cfg(feature = "metrics")]
            measurements.is_some(),
        ];
        wanted.contains(&true).then(|| Self {
            open: Vec::new(),
            #[cfg(feature = "tracing")]
            trace,
            #[cfg(feature = "metrics")]
            measurements,
        })
    }

    fn started(&mut self, event: &ExecutionEvent<'_>) {
        #[cfg(feature = "tracing")]
        let trace = {
            let parent = entry(&mut self.open, event.parent_activity_id());
            let parent = parent.and_then(|parent| parent.trace.as_ref());
            self.trace
                .as_mut()
                .map(|trace| trace.started(event, parent))
        };
        self.open.push(OpenActivity {
            id: event.activity_id(),
            invocation: None,
            #[cfg(feature = "metrics")]
            pool: PoolKey::opened_by(event),
            #[cfg(feature = "tracing")]
            trace,
        });
    }

    /// Counts `call` in the invocation its parent has open, or opens one. It
    /// answers `None` for a call under no open activity.
    fn call_started(
        &mut self,
        event: &ExecutionEvent<'_>,
        call: &DatabaseCallStarted<'_>,
    ) -> Option<()> {
        let parent = entry(&mut self.open, event.parent_activity_id())?;
        if let Some(invocation) = &mut parent.invocation {
            invocation.another_started();
            #[cfg(feature = "tracing")]
            if let Some(trace) = &mut invocation.trace {
                trace.another_started(call);
            }
        } else {
            parent.invocation = Some(OpenInvocation::new(
                #[cfg(feature = "metrics")]
                call.kind(),
                #[cfg(feature = "tracing")]
                self.trace
                    .as_ref()
                    .map(|trace| trace.invocation_started(event, call, parent.trace.as_ref())),
            ));
        }
        Some(())
    }

    /// Finishes `call`, and its invocation where it is the last one. It answers
    /// `None` for a call of no open invocation.
    fn call_finished(
        &mut self,
        event: &ExecutionEvent<'_>,
        call: &DatabaseCallFinished<'_>,
    ) -> Option<()> {
        let parent = entry(&mut self.open, event.parent_activity_id())?;
        let invocation = parent.invocation.as_mut()?;
        let finished = invocation.finish(call);
        #[cfg(feature = "metrics")]
        if let Some(measurements) = &self.measurements {
            measurements.call_finished(invocation.kind, &finished);
        }
        #[cfg(feature = "tracing")]
        if let Some((root, trace)) = self.trace.as_mut().zip(invocation.trace.as_mut()) {
            root.call_finished(event, &finished, trace);
        }
        if finished.ended.is_some() {
            parent.invocation = None;
        }
        Some(())
    }

    fn finished(&mut self, event: &ExecutionEvent<'_>) {
        #[cfg(feature = "metrics")]
        self.measure_connection(event);
        #[cfg(feature = "tracing")]
        {
            let activity = entry(&mut self.open, Some(event.activity_id()));
            let activity = activity.and_then(|activity| activity.trace.as_ref());
            if let Some((root, activity)) = self.trace.as_ref().zip(activity) {
                root.finished(event, activity);
            }
        }
        self.open
            .retain(|activity| activity.id != event.activity_id());
    }

    /// Measures the acquisition or the release that `event` finishes. The
    /// connection's owner remembers the pool, since a release does not name it.
    #[cfg(feature = "metrics")]
    fn measure_connection(&mut self, event: &ExecutionEvent<'_>) {
        let owner = entry(&mut self.open, event.parent_activity_id());
        if let Some((measurements, owner)) = self.measurements.as_ref().zip(owner) {
            match event {
                ExecutionEvent::AcquisitionFinished(acquisition) => {
                    owner.pool.route = match acquisition.outcome() {
                        AcquisitionOutcome::Acquired(selection) => Some(selection),
                        AcquisitionOutcome::Failed(failure) => failure.selection(),
                    }
                    .map(|selection| selection.route);
                    measurements.acquired(owner.pool, acquisition);
                }
                ExecutionEvent::ReleaseFinished(release) => {
                    measurements.released(owner.pool, release);
                }
                _ => {}
            }
        }
    }
}

impl LifecycleHandler for RootHandler {
    fn handle(&mut self, event: &ExecutionEvent<'_>) -> Result<(), BoxError> {
        match event {
            ExecutionEvent::DatabaseCallStarted(call) => {
                self.call_started(event, call);
            }
            ExecutionEvent::DatabaseCallFinished(call) => {
                self.call_finished(event, call);
            }
            ExecutionEvent::ReadStarted(_)
            | ExecutionEvent::FlushStarted(_)
            | ExecutionEvent::TransactionInvocationStarted(_)
            | ExecutionEvent::TransactionAttemptStarted(_)
            | ExecutionEvent::StreamStarted(_)
            | ExecutionEvent::StreamBatchStarted(_)
            | ExecutionEvent::AcquisitionStarted(_)
            | ExecutionEvent::ReleaseStarted(_) => self.started(event),
            ExecutionEvent::ReadFinished(_)
            | ExecutionEvent::FlushFinished(_)
            | ExecutionEvent::TransactionInvocationFinished(_)
            | ExecutionEvent::TransactionAttemptFinished(_)
            | ExecutionEvent::StreamFinished(_)
            | ExecutionEvent::StreamBatchFinished(_)
            | ExecutionEvent::AcquisitionFinished(_)
            | ExecutionEvent::ReleaseFinished(_) => self.finished(event),
        }
        Ok(())
    }
}
