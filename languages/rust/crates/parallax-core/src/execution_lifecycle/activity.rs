//! The activities of a root, each a handle that finishes it once: with what it
//! came to, or as abandoned where the handle is dropped first. A handle is
//! empty where nobody observes it, and one opened under it is too.

mod connection;
mod database_call;
mod statement_owner;
mod stream;
mod transaction;

use std::sync::Arc;
use std::task::{Poll, Waker};
use std::time::{Duration, Instant};

use super::diagnostic::FailureDiagnostic;
use super::dispatcher::{Attribution, Delivery, ObservedRoot};
use super::event::{ActivityFailure, Envelope, ExecutionEvent};
use crate::error::{Error, FailureId};

pub(crate) use connection::{
    AcquisitionActivity, ConnectionHold, ConnectionOwner, ReleaseActivity, Unacquired,
};
pub(crate) use database_call::{CallEnd, CallParent, FinishedCall, FinishedCalls};
pub(crate) use statement_owner::{FetchActivity, FlushActivity, ReadActivity, StreamBatchActivity};
pub(crate) use stream::StreamActivity;
pub(crate) use transaction::{AttemptActivity, InvocationActivity};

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
    /// With the failure a child of it last reported, or abandoned where none
    /// did.
    AsReported,
}

impl<'e> Ending<'e, ()> {
    fn of<T>(result: &'e Result<T, Error>) -> Self {
        match result {
            Ok(_) => Self::Completed(()),
            Err(failure) => Self::Failed(failure),
        }
    }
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

    /// Ready once no handler of the root is left, for which `waker` is woken.
    fn poll_unheard(&self, waker: &Waker) -> Poll<()> {
        self.root
            .delivery()
            .map_or(Poll::Ready(()), |mut delivery| {
                delivery.wake_unheard(self.id, waker);
                Poll::Pending
            })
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

    /// Finishes an activity that came to nothing beyond how it ended.
    fn finish<T: Copy>(
        &self,
        ending: Ending<'_, T>,
        event: impl for<'e> FnOnce(Envelope, Result<T, ActivityFailure<'e>>) -> ExecutionEvent<'e>,
    ) {
        if let Some(mut finishing) = self.finishing() {
            let ended = finishing.attributed(ending);
            let outcome = match &ended {
                Ok(completed) => Ok(*completed),
                Err(failure) => Err(failure.as_failure()),
            };
            finishing.deliver(|envelope| event(envelope, outcome), &mut false);
        }
    }
}

impl Finishing<'_> {
    /// What `ending` completed with, or its failure.
    fn attributed<T>(&mut self, ending: Ending<'_, T>) -> Result<T, AttributedFailure> {
        match ending {
            Ending::Completed(completed) => Ok(completed),
            Ending::Failed(failure) => {
                Err(self.failed(failure.failure_id(), || FailureDiagnostic::of(failure)))
            }
            Ending::AsReported => Err(self.as_reported()),
        }
    }

    /// The failure a child of the activity last reported, or its abandonment
    /// where none did.
    fn as_reported(&mut self) -> AttributedFailure {
        let abandonment = self.activity.root.abandonment();
        let held = self.held.as_ref().map(|held| held.failure);
        self.failed(held.unwrap_or_else(|| abandonment.failure_id()), || {
            FailureDiagnostic::of(abandonment)
        })
    }

    /// `failure` as the activity reports it, which its parent then holds. It is
    /// a child's where the activity holds that same one, and the activity's own
    /// otherwise.
    fn failed(
        &mut self,
        failure: FailureId,
        diagnostic: impl FnOnce() -> FailureDiagnostic,
    ) -> AttributedFailure {
        let held = self.held.take().filter(|held| held.failure == failure);
        let attributed = match held {
            Some(held) => AttributedFailure {
                diagnostic: held.diagnostic,
                cause: Some(held.child),
            },
            None => AttributedFailure {
                diagnostic: Arc::new(diagnostic()),
                cause: None,
            },
        };
        let ObservedActivity { id, parent, .. } = *self.activity;
        self.delivery
            .hold(parent, failure, id, || Arc::clone(&attributed.diagnostic));
        attributed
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
