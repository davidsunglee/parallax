use std::slice;
use std::sync::Arc;

use super::{ObservedActivity, Timing};
use crate::error::{Error, FailureId};
use crate::execution_lifecycle::diagnostic::{DatabaseFailureDiagnostic, FailureDiagnostic};
use crate::execution_lifecycle::event::{
    DatabaseCallFinished, DatabaseCallKind, DatabaseCallOutcome, DatabaseCallStarted,
    ExecutionEvent,
};
use crate::model::EntityIdentity;
use crate::port::Statement;

/// What a Database Call runs under.
#[derive(Clone, Copy)]
pub(crate) struct CallParent<'r>(Option<&'r ObservedActivity>);

/// A Database Call that finished, for a judgement of its answer to name.
#[derive(Clone, Copy)]
pub(crate) struct FinishedCall(Option<u64>);

/// The Database Calls of one invocation, finished.
#[derive(Clone, Copy)]
pub(crate) struct FinishedCalls {
    first: Option<u64>,
}

impl FinishedCalls {
    /// The call of the statement presented at `index`.
    pub(crate) fn at(self, index: usize) -> FinishedCall {
        FinishedCall(self.first.map(|first| first + index as u64))
    }
}

/// What became of one statement presented to the port.
#[derive(Clone, Copy)]
pub(crate) enum CallEnd<'e> {
    /// It ended with nothing to describe.
    Settled(DatabaseCallOutcome<'static>),
    Failed(&'e Error),
    Unconfirmed(&'e Error),
}

/// How the port was asked to run an invocation's statements.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Invocation {
    Alone(DatabaseCallKind),
    ReadPipeline,
    OrderedWrites,
}

impl Invocation {
    fn kind(self) -> DatabaseCallKind {
        match self {
            Self::Alone(kind) => kind,
            Self::ReadPipeline => DatabaseCallKind::Read,
            Self::OrderedWrites => DatabaseCallKind::Write,
        }
    }
}

impl<'r> CallParent<'r> {
    pub(super) fn of(activity: Option<&'r ObservedActivity>) -> Self {
        Self(activity)
    }

    /// Starts the Database Call of `statement`, which the port runs alone.
    pub(crate) fn call(
        self,
        target: &EntityIdentity,
        kind: DatabaseCallKind,
        statement: &'r Statement,
    ) -> InvocationCalls<'r> {
        self.start(Invocation::Alone(kind), slice::from_ref(statement), |_| {
            target
        })
    }

    /// Starts one Database Call per statement of a read pipeline, each reading
    /// the entity `target` names for its index. They finish together.
    pub(crate) fn pipeline<'m>(
        self,
        statements: &'r [Statement],
        target: impl Fn(usize) -> &'m EntityIdentity,
    ) -> InvocationCalls<'r> {
        self.start(Invocation::ReadPipeline, statements, target)
    }

    /// As [`Self::pipeline`], for the statements of an ordered write
    /// invocation.
    pub(crate) fn ordered_writes<'m>(
        self,
        statements: &'r [Statement],
        target: impl Fn(usize) -> &'m EntityIdentity,
    ) -> InvocationCalls<'r> {
        self.start(Invocation::OrderedWrites, statements, target)
    }

    fn start<'m>(
        self,
        invocation: Invocation,
        statements: &'r [Statement],
        target: impl Fn(usize) -> &'m EntityIdentity,
    ) -> InvocationCalls<'r> {
        InvocationCalls(
            self.0
                .and_then(|parent| ObservedCalls::start(parent, invocation, statements, target)),
        )
    }

    /// `judgement` of what `call` answered, whose failure this activity is then
    /// caused by where it fails with it.
    pub(crate) fn attribute_failure_to<T>(
        self,
        call: FinishedCall,
        judgement: Result<T, Error>,
    ) -> Result<T, Error> {
        if let (Some(parent), FinishedCall(Some(call)), Err(failure)) = (self.0, call, &judgement)
            && let Some(mut delivery) = parent.root.delivery()
        {
            delivery.hold(Some(parent.id), failure.failure_id(), call, || {
                Arc::new(FailureDiagnostic::of(failure))
            });
        }
        judgement
    }
}

/// The Database Calls of one invocation of the port.
pub(crate) struct InvocationCalls<'r>(Option<ObservedCalls<'r>>);

/// The calls are numbered one after the other from `first`, so they need no
/// entry of their own however many they are.
struct ObservedCalls<'r> {
    parent: &'r ObservedActivity,
    invocation: Invocation,
    statements: &'r [Statement],
    first: u64,
    timing: Timing,
}

impl InvocationCalls<'_> {
    /// Marks the moment the port answered.
    pub(crate) fn answered(&mut self) {
        if let Some(calls) = &mut self.0 {
            calls.timing.end();
        }
    }

    /// Finishes each call as `end` answers for its index.
    pub(crate) fn finished<'e>(mut self, end: impl Fn(usize) -> CallEnd<'e>) -> FinishedCalls {
        let first = self.0.take().map(|calls| {
            let first = calls.first;
            calls.finish(end);
            first
        });
        FinishedCalls { first }
    }
}

impl Drop for InvocationCalls<'_> {
    fn drop(&mut self) {
        if let Some(calls) = self.0.take() {
            let abandonment = calls.parent.root.abandonment();
            let end = if calls.invocation == Invocation::OrderedWrites {
                CallEnd::Unconfirmed(abandonment)
            } else {
                CallEnd::Failed(abandonment)
            };
            calls.finish(|_| end);
        }
    }
}

impl<'r> ObservedCalls<'r> {
    fn start<'m>(
        parent: &'r ObservedActivity,
        invocation: Invocation,
        statements: &'r [Statement],
        target: impl Fn(usize) -> &'m EntityIdentity,
    ) -> Option<Self> {
        let mut delivery = parent.root.delivery()?;
        let first = delivery.start(statements.len());
        for ((index, statement), call) in statements.iter().enumerate().zip(first..) {
            if !delivery.is_live() {
                break;
            }
            let started = |envelope| {
                ExecutionEvent::DatabaseCallStarted(DatabaseCallStarted {
                    envelope,
                    target: target(index),
                    kind: invocation.kind(),
                    statement,
                })
            };
            delivery.deliver((call, Some(parent.id)), started, &mut false);
        }
        drop(delivery);
        parent.root.is_live().then(|| Self {
            parent,
            invocation,
            statements,
            first,
            timing: Timing::start(),
        })
    }

    /// Finishes each call as `end` answers for its index, one failure rendered
    /// once however many calls end with it. The parent holds what a call failed
    /// with, and never what left one unconfirmed.
    fn finish<'e>(mut self, end: impl Fn(usize) -> CallEnd<'e>) {
        let measured = self.timing.measured_for(&self.parent.root);
        let Some(((duration, _), mut delivery)) = measured.zip(self.parent.root.delivery()) else {
            return;
        };
        let parent = Some(self.parent.id);
        let alone = matches!(self.invocation, Invocation::Alone(_));
        let shared_timing_id = (!alone).then_some(self.first);
        let mut rendered = None;
        for ((index, statement), call) in self.statements.iter().enumerate().zip(self.first..) {
            if !delivery.is_live() {
                break;
            }
            let outcome = match end(index) {
                CallEnd::Settled(outcome) => outcome,
                CallEnd::Failed(failure) => {
                    let diagnostic = rendered_once(&mut rendered, failure);
                    delivery.hold(parent, failure.failure_id(), call, || {
                        Arc::clone(diagnostic)
                    });
                    DatabaseCallOutcome::Failed(described(diagnostic, failure))
                }
                CallEnd::Unconfirmed(failure) => {
                    let diagnostic = rendered_once(&mut rendered, failure);
                    DatabaseCallOutcome::Unconfirmed(described(diagnostic, failure))
                }
            };
            let finished = |envelope| {
                ExecutionEvent::DatabaseCallFinished(DatabaseCallFinished {
                    envelope,
                    statement,
                    duration,
                    shared_timing_id,
                    outcome,
                })
            };
            delivery.deliver((call, parent), finished, &mut false);
        }
    }
}

/// The diagnostic of `failure`, which `last` holds where the call before met
/// the same one.
fn rendered_once<'a>(
    last: &'a mut Option<(FailureId, Arc<FailureDiagnostic>)>,
    failure: &Error,
) -> &'a Arc<FailureDiagnostic> {
    let id = failure.failure_id();
    let kept = last.take().filter(|(rendered, _)| *rendered == id);
    let (_, diagnostic) =
        last.insert(kept.unwrap_or_else(|| (id, Arc::new(FailureDiagnostic::of(failure)))));
    diagnostic
}

fn described<'a>(
    diagnostic: &'a FailureDiagnostic,
    failure: &'a Error,
) -> DatabaseFailureDiagnostic<'a> {
    DatabaseFailureDiagnostic::new(diagnostic, failure.as_database_error())
}
