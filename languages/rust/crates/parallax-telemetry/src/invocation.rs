#[cfg(feature = "metrics")]
use parallax::DatabaseCallKind;
use parallax::{DatabaseCallFinished, DatabaseCallOutcome};

#[cfg(feature = "tracing")]
use crate::trace::InvocationTrace;

/// An invocation of the database whose Database Calls have started and not all
/// finished. It counts them and keeps none, since they are any number.
pub(crate) struct OpenInvocation {
    #[cfg(feature = "metrics")]
    pub(crate) kind: DatabaseCallKind,
    started: u64,
    finished: u64,
    /// How many of those that finished did as failed.
    #[cfg(feature = "tracing")]
    failed: u64,
    /// How the first call ended that did not complete, and where it stands among
    /// those of its invocation, from 1.
    shortfall: Option<(CallOutcome, u64)>,
    #[cfg(feature = "tracing")]
    pub(crate) trace: Option<InvocationTrace>,
}

/// What an invocation makes of a Database Call that finished.
pub(crate) struct FinishedCall<'e> {
    pub(crate) call: &'e DatabaseCallFinished<'e>,
    #[cfg(feature = "metrics")]
    pub(crate) outcome: CallOutcome,
    /// Whether it is the first of its invocation that did not complete.
    #[cfg(feature = "tracing")]
    pub(crate) is_first_shortfall: bool,
    /// How the invocation ended, if this is the last of its calls.
    pub(crate) ended: Option<EndedInvocation>,
}

#[derive(Clone, Copy)]
pub(crate) struct EndedInvocation {
    pub(crate) outcome: CallOutcome,
    #[cfg(feature = "tracing")]
    pub(crate) calls: u64,
    /// The position of the call the failure is of, where it is of one.
    #[cfg(feature = "tracing")]
    pub(crate) failed_call: Option<u64>,
}

impl OpenInvocation {
    /// The invocation whose first call has started.
    pub(crate) fn new(
        #[cfg(feature = "metrics")] kind: DatabaseCallKind,
        #[cfg(feature = "tracing")] trace: Option<InvocationTrace>,
    ) -> Self {
        Self {
            #[cfg(feature = "metrics")]
            kind,
            started: 1,
            finished: 0,
            #[cfg(feature = "tracing")]
            failed: 0,
            shortfall: None,
            #[cfg(feature = "tracing")]
            trace,
        }
    }

    pub(crate) fn another_started(&mut self) {
        self.started += 1;
    }

    pub(crate) fn finish<'e>(&mut self, call: &'e DatabaseCallFinished<'e>) -> FinishedCall<'e> {
        self.finished += 1;
        let outcome = CallOutcome::of(call.outcome());
        let is_first_shortfall = outcome != CallOutcome::Completed && self.shortfall.is_none();
        if is_first_shortfall {
            self.shortfall = Some((outcome, self.finished));
        }
        #[cfg(feature = "tracing")]
        {
            self.failed += u64::from(outcome == CallOutcome::Failed);
        }
        FinishedCall {
            call,
            #[cfg(feature = "metrics")]
            outcome,
            #[cfg(feature = "tracing")]
            is_first_shortfall,
            ended: (self.finished == self.started).then(|| EndedInvocation {
                outcome: self
                    .shortfall
                    .map_or(CallOutcome::Completed, |(outcome, _)| outcome),
                #[cfg(feature = "tracing")]
                calls: self.started,
                #[cfg(feature = "tracing")]
                failed_call: self.failed_call(),
            }),
        }
    }

    /// The position of the call that failed. A failure every call finished with is
    /// that of the invocation, and claims of none that its statement failed.
    #[cfg(feature = "tracing")]
    fn failed_call(&self) -> Option<u64> {
        self.shortfall
            .filter(|(outcome, _)| *outcome == CallOutcome::Failed && self.failed < self.started)
            .map(|(_, position)| position)
    }
}

/// How a Database Call ended, or the invocation that carried it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CallOutcome {
    Completed,
    Failed,
    NotExecuted,
    Unconfirmed,
}

impl CallOutcome {
    pub(crate) const fn of(outcome: DatabaseCallOutcome<'_>) -> Self {
        match outcome {
            DatabaseCallOutcome::ReadCompleted { .. }
            | DatabaseCallOutcome::WriteCompleted { .. }
            | DatabaseCallOutcome::WriteRowsCompleted { .. } => Self::Completed,
            DatabaseCallOutcome::Failed(_) => Self::Failed,
            DatabaseCallOutcome::NotExecuted => Self::NotExecuted,
            DatabaseCallOutcome::Unconfirmed(_) => Self::Unconfirmed,
        }
    }

    /// The outcome as every signal names it.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::NotExecuted => "not-executed",
            Self::Unconfirmed => "unconfirmed",
        }
    }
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
