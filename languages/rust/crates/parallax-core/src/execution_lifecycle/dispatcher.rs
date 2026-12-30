use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::task::Waker;

use super::diagnostic::FailureDiagnostic;
use super::event::{Envelope, ExecutionEvent};
use super::provider::{ExecutionId, LifecycleHandler, LifecycleHandlerError, Providers};
use crate::error::{Error, FailureId};

/// One root execution some handler accepted: who receives its events, and
/// where its delivery stands.
pub(super) struct ObservedRoot {
    execution_id: ExecutionId,
    providers: Arc<Providers>,
    /// Whether a handler is left, read without waiting on a delivery so that
    /// no clock is read for nobody and none waits on a handler.
    live: AtomicBool,
    /// What an activity of the root fails with where it is dropped unfinished,
    /// one failure however many are.
    abandonment: LazyLock<Error>,
    dispatcher: Mutex<Dispatcher>,
}

/// A handler still receiving its root's events, and which provider opened it.
pub(super) struct LiveHandler {
    pub(super) provider_position: usize,
    pub(super) handler: Box<dyn LifecycleHandler>,
}

struct Dispatcher {
    handlers: Vec<LiveHandler>,
    sequence: u64,
    started: u64,
    open: Vec<OpenActivity>,
}

/// An activity started and not finished, with the last failure a child of it
/// reported and the task that waits only while a handler is left.
struct OpenActivity {
    id: u64,
    held: Option<Attribution>,
    waiting: Option<Waker>,
}

/// A failure an activity's child reported, which the activity names that child
/// for if it fails with it.
pub(super) struct Attribution {
    pub(super) failure: FailureId,
    pub(super) child: u64,
    pub(super) diagnostic: Arc<FailureDiagnostic>,
}

impl ObservedRoot {
    pub(super) fn new(
        execution_id: ExecutionId,
        providers: Arc<Providers>,
        handlers: Vec<LiveHandler>,
        abandonment: fn() -> Error,
    ) -> Self {
        Self {
            execution_id,
            providers,
            live: AtomicBool::new(true),
            abandonment: LazyLock::new(abandonment),
            dispatcher: Mutex::new(Dispatcher {
                handlers,
                sequence: 0,
                started: 0,
                open: Vec::new(),
            }),
        }
    }

    pub(super) fn is_live(&self) -> bool {
        self.live.load(Ordering::Acquire) && !self.dispatcher.is_poisoned()
    }

    pub(super) fn abandonment(&self) -> &Error {
        &self.abandonment
    }

    /// The root's turn to deliver, none once no handler is left. A callback
    /// that panicked poisoned the lock, which ended delivery for good.
    pub(super) fn delivery(&self) -> Option<Delivery<'_>> {
        let dispatcher = self.dispatcher.lock().ok()?;
        let live = !dispatcher.handlers.is_empty();
        live.then_some(Delivery {
            root: self,
            dispatcher,
        })
    }
}

/// Exclusive use of a root's handlers, held from an event's numbering to the
/// last handler's return.
pub(super) struct Delivery<'r> {
    root: &'r ObservedRoot,
    dispatcher: MutexGuard<'r, Dispatcher>,
}

impl Delivery<'_> {
    /// The first of `count` activities starting now, numbered one after the
    /// other.
    pub(super) fn start(&mut self, count: usize) -> u64 {
        let first = self.dispatcher.started + 1;
        self.dispatcher.started += count as u64;
        first
    }

    /// Keeps a place for what the children of `activity` report.
    pub(super) fn open(&mut self, activity: u64) {
        self.dispatcher.open.push(OpenActivity {
            id: activity,
            held: None,
            waiting: None,
        });
    }

    /// Whether a handler is left, which an earlier event of this turn may have
    /// been the last to reach.
    pub(super) fn is_live(&self) -> bool {
        !self.dispatcher.handlers.is_empty()
    }

    /// Has `waker` woken if the last handler is dropped while `activity` is
    /// open.
    pub(super) fn wake_unheard(&mut self, activity: u64, waker: &Waker) {
        let open = self.dispatcher.open.iter_mut();
        open.filter(|entry| entry.id == activity)
            .for_each(|entry| entry.waiting = Some(waker.clone()));
    }

    /// The last failure a child of `activity`, which has finished, reported.
    pub(super) fn close(&mut self, activity: u64) -> Option<Attribution> {
        let open = &mut self.dispatcher.open;
        let index = open.iter().position(|entry| entry.id == activity)?;
        open.swap_remove(index).held
    }

    /// Has `activity` hold `failure` as its child `child` reported it, in place
    /// of a different failure. The same one stays with its latest-started
    /// reporter and the diagnostic first rendered of it.
    pub(super) fn hold(
        &mut self,
        activity: Option<u64>,
        failure: FailureId,
        child: u64,
        diagnostic: impl FnOnce() -> Arc<FailureDiagnostic>,
    ) {
        let mut open = self.dispatcher.open.iter_mut();
        let Some(entry) = open.find(|entry| Some(entry.id) == activity) else {
            return;
        };
        match &mut entry.held {
            Some(held) if held.failure == failure => held.child = held.child.max(child),
            held => {
                *held = Some(Attribution {
                    failure,
                    child,
                    diagnostic: diagnostic(),
                });
            }
        }
    }

    /// Delivers `event` of `activity` to each handler in turn, noting in
    /// `received` as soon as one returns from it. One that fails receives
    /// nothing more, and its provider is told why.
    pub(super) fn deliver<'e>(
        &mut self,
        (activity_id, parent_activity_id): (u64, Option<u64>),
        event: impl FnOnce(Envelope) -> ExecutionEvent<'e>,
        received: &mut bool,
    ) {
        let root = self.root;
        self.dispatcher.sequence += 1;
        let sequence = self.dispatcher.sequence;
        let event = event(Envelope {
            execution_id: root.execution_id,
            sequence,
            activity_id,
            parent_activity_id,
        });
        root.providers.calling(|providers| {
            self.dispatcher.handlers.retain_mut(|live| {
                let Err(failure) = live.handler.handle(&event) else {
                    *received = true;
                    return true;
                };
                providers[live.provider_position].report_handler_error(&LifecycleHandlerError {
                    execution_id: root.execution_id,
                    sequence,
                    activity_id,
                    handler_type: live.handler.type_name(),
                    provider_position: live.provider_position,
                    diagnostic: FailureDiagnostic::of_boxed(&failure),
                });
                false
            });
        });
        let live = self.is_live();
        root.live.store(live, Ordering::Release);
        if !live {
            let open = self.dispatcher.open.drain(..);
            open.filter_map(|entry| entry.waiting).for_each(Waker::wake);
        }
    }
}
