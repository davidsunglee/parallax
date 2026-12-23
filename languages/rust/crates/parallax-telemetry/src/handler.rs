#[cfg(feature = "metrics")]
use std::sync::Arc;

#[cfg(feature = "metrics")]
use parallax::AcquisitionOutcome;
use parallax::{
    BoxError, DatabaseCallFinished, DatabaseCallKind, DatabaseCallOutcome, ExecutionEvent,
    LifecycleHandler,
};

#[cfg(feature = "metrics")]
use crate::measurements::{Measurements, PoolKey};
#[cfg(feature = "tracing")]
use crate::trace::{ActivityTrace, RootTrace};

/// What turns one root's events into signals. It keeps an entry for each
/// activity that is open, and none for a Database Call, since one invocation
/// starts any number of those.
pub(crate) struct RootHandler {
    open: Vec<OpenActivity>,
    #[cfg(feature = "tracing")]
    trace: Option<RootTrace>,
    #[cfg(feature = "metrics")]
    measurements: Option<Arc<Measurements>>,
}

struct OpenActivity {
    id: u64,
    /// What the Database Calls last started under it do. An activity makes one
    /// invocation at a time, whose calls all do the same.
    calls: DatabaseCallKind,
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
            calls: DatabaseCallKind::Read,
            #[cfg(feature = "metrics")]
            pool: PoolKey::opened_by(event),
            #[cfg(feature = "tracing")]
            trace,
        });
    }

    fn calls_started(&mut self, event: &ExecutionEvent<'_>, kind: DatabaseCallKind) {
        let parent = event.parent_activity_id();
        self.open
            .iter_mut()
            .filter(|activity| Some(activity.id) == parent)
            .for_each(|activity| activity.calls = kind);
    }

    fn call_finished(&mut self, event: &ExecutionEvent<'_>, call: &DatabaseCallFinished<'_>) {
        let parent = entry(&mut self.open, event.parent_activity_id());
        let finished = FinishedCall {
            call,
            kind: parent
                .as_ref()
                .map_or(DatabaseCallKind::Read, |parent| parent.calls),
            times_invocation: call
                .shared_timing_id()
                .is_none_or(|first| first == event.activity_id()),
        };
        #[cfg(feature = "tracing")]
        if let Some(root) = &mut self.trace {
            let parent = parent.and_then(|parent| parent.trace.as_ref());
            root.call_finished(event, &finished, parent);
        }
        #[cfg(feature = "metrics")]
        if let Some(measurements) = &self.measurements {
            measurements.call_finished(&finished);
        }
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

/// A Database Call that finished, and what its Finished event leaves to the
/// events before it.
pub(crate) struct FinishedCall<'e> {
    pub(crate) call: &'e DatabaseCallFinished<'e>,
    pub(crate) kind: DatabaseCallKind,
    /// Whether it is the one call of its invocation that the invocation's
    /// duration is counted for.
    pub(crate) times_invocation: bool,
}

#[cfg(feature = "tracing")]
impl FinishedCall<'_> {
    pub(crate) fn returned_rows(&self) -> Option<u64> {
        match self.call.outcome() {
            DatabaseCallOutcome::ReadCompleted { returned_rows }
            | DatabaseCallOutcome::WriteRowsCompleted { returned_rows } => Some(returned_rows),
            _ => None,
        }
    }

    pub(crate) fn affected_rows(&self) -> Option<u64> {
        match self.call.outcome() {
            DatabaseCallOutcome::WriteCompleted { affected_rows } => Some(affected_rows),
            _ => None,
        }
    }
}

/// How a Database Call ended, as every signal names it.
pub(crate) fn call_outcome(outcome: DatabaseCallOutcome<'_>) -> &'static str {
    match outcome {
        DatabaseCallOutcome::ReadCompleted { .. }
        | DatabaseCallOutcome::WriteCompleted { .. }
        | DatabaseCallOutcome::WriteRowsCompleted { .. } => "completed",
        DatabaseCallOutcome::Failed(_) => "failed",
        DatabaseCallOutcome::NotExecuted => "not-executed",
        DatabaseCallOutcome::Unconfirmed(_) => "unconfirmed",
    }
}

impl LifecycleHandler for RootHandler {
    fn handle(&mut self, event: &ExecutionEvent<'_>) -> Result<(), BoxError> {
        match event {
            ExecutionEvent::DatabaseCallStarted(call) => self.calls_started(event, call.kind()),
            ExecutionEvent::DatabaseCallFinished(call) => self.call_finished(event, call),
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
