use parallax::{
    ActivityFailure, AttemptFailure, ConnectionAcquisitionOutcome, DatabaseCallOutcome,
    DatabaseFailureDiagnostic, ExecutionEvent, FailureDiagnostic, FlushOutcome, ReadOutcome,
    StreamOutcome, StreamPageOutcome, TransactionAttemptOutcome, TransactionInvocationOutcome,
};

use crate::invocation::FinishedCall;

/// How an activity ended, as its span and its log record both tell it.
#[derive(Clone, Copy)]
pub(crate) struct Ending<'e> {
    pub(crate) outcome: &'static str,
    pub(crate) failure: Option<EndingFailure<'e>>,
}

/// What an activity failed with, and what its kind of activity adds to that.
#[derive(Clone, Copy)]
pub(crate) struct EndingFailure<'e> {
    pub(crate) diagnostic: &'e FailureDiagnostic,
    pub(crate) cause_activity_id: Option<u64>,
    /// What a Database Call adds.
    pub(crate) database: Option<DatabaseFailureDiagnostic<'e>>,
    /// What an attempt that had begun adds.
    pub(crate) attempt: Option<AttemptFailure<'e>>,
    /// Why such an attempt could not roll back.
    pub(crate) rollback: Option<&'e FailureDiagnostic>,
}

impl<'e> Ending<'e> {
    /// The ending `event` reports, which is a Finished one and no Database Call's.
    pub(crate) fn of(event: &ExecutionEvent<'e>) -> Self {
        match event {
            ExecutionEvent::TransactionAttemptFinished(attempt) => {
                Self::of_attempt(attempt.outcome())
            }
            _ => match failure_of(event) {
                Some(failure) => Self::ended_by("failed", EndingFailure::of(failure)),
                None => Self::without_failure(success_of(event)),
            },
        }
    }

    const fn without_failure(outcome: &'static str) -> Self {
        Self {
            outcome,
            failure: None,
        }
    }

    const fn ended_by(outcome: &'static str, failure: EndingFailure<'e>) -> Self {
        Self {
            outcome,
            failure: Some(failure),
        }
    }

    pub(crate) fn of_call(finished: &FinishedCall<'e>) -> Self {
        let failure = match finished.call.outcome() {
            DatabaseCallOutcome::Failed(database) | DatabaseCallOutcome::Unconfirmed(database) => {
                Some(EndingFailure {
                    database: Some(database),
                    ..EndingFailure::of(ActivityFailure::Direct(database.failure()))
                })
            }
            _ => None,
        };
        Self {
            outcome: finished.outcome.name(),
            failure,
        }
    }

    fn of_attempt(outcome: TransactionAttemptOutcome<'e>) -> Self {
        match outcome {
            TransactionAttemptOutcome::Committed => Self::without_failure("committed"),
            TransactionAttemptOutcome::RolledBack(attempt) => {
                Self::ended_by("rolled-back", EndingFailure::of_attempt(attempt, None))
            }
            TransactionAttemptOutcome::RollbackFailed { trigger, rollback } => Self::ended_by(
                "rollback-failed",
                EndingFailure::of_attempt(trigger, Some(rollback)),
            ),
            TransactionAttemptOutcome::BeginFailed(failure) => {
                Self::ended_by("begin-failed", EndingFailure::of(failure))
            }
        }
    }
}

/// Why the activity failed that `event` finishes, where it is one that fails in
/// no way of its own.
fn failure_of<'e>(event: &ExecutionEvent<'e>) -> Option<ActivityFailure<'e>> {
    let failure = match event {
        ExecutionEvent::ReadFinished(read) => match read.outcome() {
            ReadOutcome::Failed(failure) => failure,
            ReadOutcome::Completed => return None,
        },
        ExecutionEvent::FlushFinished(flush) => match flush.outcome() {
            FlushOutcome::Failed(failure) => failure,
            FlushOutcome::Completed => return None,
        },
        ExecutionEvent::TransactionInvocationFinished(invocation) => match invocation.outcome() {
            TransactionInvocationOutcome::Failed(failure) => failure,
            TransactionInvocationOutcome::Committed => return None,
        },
        ExecutionEvent::StreamFinished(stream) => match stream.outcome() {
            StreamOutcome::Failed(failure) => failure,
            StreamOutcome::Exhausted | StreamOutcome::ClosedEarly => return None,
        },
        ExecutionEvent::StreamPageFinished(page) => match page.outcome() {
            StreamPageOutcome::Failed(failure) => failure,
            StreamPageOutcome::Completed => return None,
        },
        ExecutionEvent::ConnectionAcquisitionFinished(acquisition) => match acquisition.outcome() {
            ConnectionAcquisitionOutcome::Failed(failure) => {
                ActivityFailure::Direct(failure.diagnostic())
            }
            ConnectionAcquisitionOutcome::Acquired(_) => return None,
        },
        _ => return None,
    };
    Some(failure)
}

/// What the activity came to that `event` finishes without a failure.
fn success_of(event: &ExecutionEvent<'_>) -> &'static str {
    match event {
        ExecutionEvent::TransactionInvocationFinished(_) => "committed",
        ExecutionEvent::StreamFinished(stream) => match stream.outcome() {
            StreamOutcome::ClosedEarly => "closed-early",
            _ => "exhausted",
        },
        ExecutionEvent::ConnectionAcquisitionFinished(_) => "acquired",
        ExecutionEvent::ConnectionReleaseFinished(release) => {
            release.cleanup().disposition().name()
        }
        _ => "completed",
    }
}

impl<'e> EndingFailure<'e> {
    fn of(failure: ActivityFailure<'e>) -> Self {
        Self {
            diagnostic: failure.diagnostic(),
            cause_activity_id: failure.cause_activity_id(),
            database: None,
            attempt: None,
            rollback: None,
        }
    }

    fn of_attempt(attempt: AttemptFailure<'e>, rollback: Option<&'e FailureDiagnostic>) -> Self {
        Self {
            attempt: Some(attempt),
            rollback,
            ..Self::of(attempt.failure())
        }
    }
}
