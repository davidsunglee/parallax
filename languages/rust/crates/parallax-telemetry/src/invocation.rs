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
    /// How the first call ended that did not complete.
    shortfall: Option<&'static str>,
    #[cfg(feature = "tracing")]
    pub(crate) trace: Option<InvocationTrace>,
}

/// What an invocation makes of a Database Call that finished.
pub(crate) struct FinishedCall<'e> {
    pub(crate) call: &'e DatabaseCallFinished<'e>,
    /// Where the call stands among those of its invocation, from 1, if it is the
    /// first that did not complete.
    #[cfg(feature = "tracing")]
    pub(crate) first_shortfall: Option<u64>,
    /// How the invocation ended, if this is the last of its calls.
    pub(crate) ended: Option<EndedInvocation>,
}

#[derive(Clone, Copy)]
pub(crate) struct EndedInvocation {
    pub(crate) outcome: &'static str,
    #[cfg(feature = "tracing")]
    pub(crate) calls: u64,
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
        let outcome = call_outcome(call.outcome());
        let falls_short = outcome != COMPLETED && self.shortfall.is_none();
        if falls_short {
            self.shortfall = Some(outcome);
        }
        FinishedCall {
            call,
            #[cfg(feature = "tracing")]
            first_shortfall: falls_short.then_some(self.finished),
            ended: (self.finished == self.started).then(|| EndedInvocation {
                outcome: self.shortfall.unwrap_or(COMPLETED),
                #[cfg(feature = "tracing")]
                calls: self.started,
            }),
        }
    }
}

const COMPLETED: &str = "completed";

/// How a Database Call ended, as every signal names it.
pub(crate) fn call_outcome(outcome: DatabaseCallOutcome<'_>) -> &'static str {
    match outcome {
        DatabaseCallOutcome::ReadCompleted { .. }
        | DatabaseCallOutcome::WriteCompleted { .. }
        | DatabaseCallOutcome::WriteRowsCompleted { .. } => COMPLETED,
        DatabaseCallOutcome::Failed(_) => "failed",
        DatabaseCallOutcome::NotExecuted => "not-executed",
        DatabaseCallOutcome::Unconfirmed(_) => "unconfirmed",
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
