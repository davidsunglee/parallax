use std::any::type_name;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use super::{
    ConnectionOwner, Ending, Finishing, FlushActivity, ObservedActivity, ObservedRoot,
    ReadActivity, StreamActivity,
};
use crate::auto_retry::RetryPolicy;
use crate::concurrency::Concurrency;
use crate::error::{Error, FailureId};
use crate::execution_lifecycle::diagnostic::FailureDiagnostic;
use crate::execution_lifecycle::event::{
    AttemptFailure, AttemptPhase, ExecutionEvent, FlushTrigger, ReadPurpose,
    TransactionAttemptFinished, TransactionAttemptOutcome, TransactionAttemptStarted,
    TransactionInvocationFinished, TransactionInvocationOutcome, TransactionInvocationStarted,
};
use crate::model::EntityIdentity;
use crate::port::{AccessMode, IsolationLevel};
use crate::provenance::ModelEdition;

/// A transaction with all its attempts.
pub(crate) struct InvocationActivity(Option<ObservedInvocation>);

struct ObservedInvocation {
    activity: ObservedActivity,
    committed: AtomicBool,
}

impl InvocationActivity {
    pub(crate) const fn unobserved() -> Self {
        Self(None)
    }

    pub(in crate::execution_lifecycle) fn root(
        root: &Arc<ObservedRoot>,
        access_mode: AccessMode,
        isolation: IsolationLevel,
        retry_policy: RetryPolicy,
        concurrency: Option<Concurrency>,
    ) -> Self {
        let started = ObservedActivity::start(root, None, |envelope| {
            ExecutionEvent::TransactionInvocationStarted(TransactionInvocationStarted {
                envelope,
                access_mode,
                isolation,
                retry_policy,
                concurrency,
            })
        });
        Self(started.map(|activity| ObservedInvocation {
            activity,
            committed: AtomicBool::new(false),
        }))
    }

    /// Starts an attempt that adopted the model of `edition`.
    pub(crate) fn attempt(&self, edition: &ModelEdition) -> AttemptActivity {
        let started = self.0.as_ref().and_then(|invocation| {
            invocation.activity.start_child(|envelope| {
                ExecutionEvent::TransactionAttemptStarted(TransactionAttemptStarted {
                    envelope,
                    edition,
                })
            })
        });
        AttemptActivity(started.map(|activity| ObservedAttempt {
            activity,
            standing: Standing::Beginning,
        }))
    }

    /// Records that an attempt committed, which is how the invocation finishes
    /// from then on, dropped or not.
    pub(crate) fn committed(&self) {
        if let Some(invocation) = &self.0 {
            invocation.committed.store(true, Ordering::Relaxed);
        }
    }

    /// Finishes with what its last attempt failed with.
    pub(crate) fn failed(mut self) {
        if let Some(invocation) = self.0.take() {
            invocation.finish(Ending::AsReported);
        }
    }
}

impl Drop for InvocationActivity {
    fn drop(&mut self) {
        if let Some(invocation) = self.0.take() {
            invocation.finish(if invocation.committed.load(Ordering::Relaxed) {
                Ending::Completed(())
            } else {
                Ending::Failed(invocation.activity.root.abandonment())
            });
        }
    }
}

impl ObservedInvocation {
    fn finish(&self, ending: Ending<'_, ()>) {
        self.activity.finish(ending, |envelope, ended| {
            let outcome = ended.map_or_else(TransactionInvocationOutcome::Failed, |()| {
                TransactionInvocationOutcome::Committed
            });
            ExecutionEvent::TransactionInvocationFinished(TransactionInvocationFinished {
                envelope,
                outcome,
            })
        });
    }
}

/// An attempt of a transaction. Dropping it finishes it as it stands, which is
/// abandoned until it is said to have failed or committed.
pub(crate) struct AttemptActivity(Option<ObservedAttempt>);

struct ObservedAttempt {
    activity: ObservedActivity,
    standing: Standing,
}

/// What an attempt would finish with if it finished now.
enum Standing {
    /// Its connection is still to be had, inside a transaction.
    Beginning,
    /// It has begun, and does the work of this phase.
    In(AttemptPhase),
    Failed(StandingFailure),
    Committed,
}

/// What an attempt that had begun failed with, detached from what its closure
/// returned: the type of that, and the Parallax failure it is or propagates.
struct StandingFailure {
    phase: AttemptPhase,
    type_name: &'static str,
    failure: Option<Error>,
    retry_eligible: bool,
    rollback: Option<FailureDiagnostic>,
}

impl AttemptActivity {
    /// What an operation of the attempt fails with where it is dropped
    /// unfinished, as every activity that it leaves open reports.
    pub(crate) fn abandonment(&self) -> Option<Error> {
        let attempt = self.0.as_ref()?;
        Some(attempt.activity.root.abandonment().clone())
    }

    pub(crate) fn connection_owner(&self) -> ConnectionOwner {
        ConnectionOwner::of(self.observed())
    }

    pub(crate) fn read(&self, target: &EntityIdentity, purpose: ReadPurpose) -> ReadActivity {
        ReadActivity::under(self.observed(), target, purpose)
    }

    pub(crate) fn stream(
        &self,
        target: &EntityIdentity,
        purpose: ReadPurpose,
        batch_size: u64,
    ) -> StreamActivity {
        StreamActivity::under(self.observed(), target, purpose, batch_size)
    }

    pub(crate) fn flush(&self, trigger: FlushTrigger) -> FlushActivity {
        FlushActivity::under(self.observed(), trigger)
    }

    fn observed(&self) -> Option<&ObservedActivity> {
        self.0.as_ref().map(|attempt| &attempt.activity)
    }

    /// Goes on to the work of `phase`, the first of which says that the
    /// attempt's transaction is open.
    pub(crate) fn entered(&mut self, phase: AttemptPhase) {
        self.stands(Standing::In(phase));
    }

    pub(crate) fn committed(&mut self) {
        self.stands(Standing::Committed);
    }

    fn stands(&mut self, standing: Standing) {
        if let Some(attempt) = &mut self.0 {
            attempt.standing = standing;
        }
    }

    /// Records what ended the work of the phase the attempt is in: an error of
    /// the type `type_name`, the Parallax failure it is or propagates, and
    /// whether the retry policy admits another attempt after it.
    pub(crate) fn failed(
        &mut self,
        type_name: &'static str,
        failure: Option<&Error>,
        retry_eligible: bool,
    ) {
        if let Some(ObservedAttempt { standing, .. }) = &mut self.0
            && let Standing::In(phase) = *standing
        {
            *standing = Standing::Failed(StandingFailure {
                phase,
                type_name,
                failure: failure.cloned(),
                retry_eligible,
                rollback: None,
            });
        }
    }

    /// Records that rolling back after the failure failed with `failure`, where
    /// a handler is left to be told.
    pub(crate) fn rollback_failed(&mut self, failure: &Error) {
        if let Some(ObservedAttempt {
            activity,
            standing: Standing::Failed(failed),
        }) = &mut self.0
            && activity.root.is_live()
        {
            failed.rollback = Some(FailureDiagnostic::of(failure));
        }
    }
}

impl Drop for AttemptActivity {
    fn drop(&mut self) {
        if let Some(attempt) = self.0.take() {
            attempt.finish();
        }
    }
}

impl ObservedAttempt {
    fn finish(self) {
        let Some(mut finishing) = self.activity.finishing() else {
            return;
        };
        let failed = match self.standing {
            Standing::Committed => {
                return finish_attempt(finishing, TransactionAttemptOutcome::Committed);
            }
            Standing::Beginning => {
                let failure = finishing.as_reported();
                let outcome = TransactionAttemptOutcome::BeginFailed(failure.as_failure());
                return finish_attempt(finishing, outcome);
            }
            Standing::In(phase) => StandingFailure {
                phase,
                type_name: type_name::<Error>(),
                failure: Some(self.activity.root.abandonment().clone()),
                retry_eligible: false,
                rollback: None,
            },
            Standing::Failed(failed) => failed,
        };
        let propagated = failed.failure.as_ref();
        let identity = propagated.map_or_else(FailureId::next, Error::failure_id);
        let attributed = finishing.failed(identity, || {
            FailureDiagnostic::of_returned(failed.type_name, propagated)
        });
        let trigger = AttemptFailure {
            phase: failed.phase,
            failure: attributed.as_failure(),
            retry_eligible: failed.retry_eligible,
        };
        let outcome = match &failed.rollback {
            None => TransactionAttemptOutcome::RolledBack(trigger),
            Some(rollback) => TransactionAttemptOutcome::RollbackFailed { trigger, rollback },
        };
        finish_attempt(finishing, outcome);
    }
}

fn finish_attempt(finishing: Finishing<'_>, outcome: TransactionAttemptOutcome<'_>) {
    finishing.deliver(
        |envelope| {
            ExecutionEvent::TransactionAttemptFinished(TransactionAttemptFinished {
                envelope,
                outcome,
            })
        },
        &mut false,
    );
}
