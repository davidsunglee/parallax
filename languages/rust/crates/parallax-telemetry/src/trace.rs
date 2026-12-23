use std::time::Duration;

use parallax::{AcquisitionOutcome, CleanupCode, CleanupIssue, ExecutionEvent, ReleaseOutcome};
use tracing::Span;

use crate::ending::Ending;
use crate::handler::FinishedCall;
use crate::{logs, spans};

/// Which of the `tracing` signals to give, and what the text in them may say.
#[derive(Debug, Clone)]
pub(crate) struct Settings {
    pub(crate) logs: bool,
    pub(crate) spans: bool,
    pub(crate) disclosure: Disclosure,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Disclosure {
    pub(crate) statement_text: bool,
    pub(crate) failure_text: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            logs: true,
            spans: true,
            disclosure: Disclosure {
                statement_text: true,
                failure_text: false,
            },
        }
    }
}

impl Settings {
    /// What traces a root, whose spans and records stand under the span that is
    /// current here.
    pub(crate) fn open(&self) -> Option<RootTrace> {
        (self.logs || self.spans).then(|| RootTrace {
            settings: self.clone(),
            caller: Span::current(),
            totals: Totals::default(),
        })
    }
}

/// The spans and log records of one root.
pub(crate) struct RootTrace {
    settings: Settings,
    caller: Span,
    totals: Totals,
}

/// The span of one open activity, or where one would stand.
pub(crate) struct ActivityTrace {
    span: Option<Span>,
    /// What encloses the activity: the nearest activity that has a span, or
    /// the caller.
    enclosing: Span,
}

impl ActivityTrace {
    /// What the activity's records and the spans of its children stand under.
    fn context(&self) -> &Span {
        self.span.as_ref().unwrap_or(&self.enclosing)
    }
}

/// What one root did, which its summary states.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Totals {
    pub(crate) attempts: u64,
    pub(crate) reads: u64,
    pub(crate) flushes: u64,
    pub(crate) stream_batches: u64,
    pub(crate) database_calls: u64,
    pub(crate) database_duration_ns: u64,
    pub(crate) returned_rows: u64,
    pub(crate) affected_rows: u64,
}

impl Totals {
    fn count_started(&mut self, event: &ExecutionEvent<'_>) {
        match event {
            ExecutionEvent::TransactionAttemptStarted(_) => self.attempts += 1,
            ExecutionEvent::ReadStarted(_) => self.reads += 1,
            ExecutionEvent::FlushStarted(_) => self.flushes += 1,
            ExecutionEvent::StreamBatchStarted(_) => self.stream_batches += 1,
            _ => {}
        }
    }

    fn count_call(&mut self, finished: &FinishedCall<'_>) {
        self.database_calls += 1;
        if finished.times_invocation {
            self.database_duration_ns += nanoseconds(finished.call.duration());
        }
        self.returned_rows += finished.returned_rows().unwrap_or(0);
        self.affected_rows += finished.affected_rows().unwrap_or(0);
    }
}

/// `duration` as every span and log record states it.
pub(crate) fn nanoseconds(duration: Duration) -> u64 {
    u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX)
}

/// The problems met in releasing a connection that `event` tells of. The
/// Database reports none of them elsewhere, since a handler received the event.
fn cleanup_problems(event: &ExecutionEvent<'_>) -> Vec<CleanupCode> {
    let cleanup = match event {
        ExecutionEvent::ReleaseFinished(release) => Some(release.cleanup()),
        ExecutionEvent::AcquisitionFinished(acquisition) => match acquisition.outcome() {
            AcquisitionOutcome::Failed(failure) => failure.cleanup(),
            AcquisitionOutcome::Acquired(_) => None,
        },
        _ => None,
    };
    cleanup
        .map_or(&[][..], ReleaseOutcome::issues)
        .iter()
        .map(CleanupIssue::code)
        .filter(|code| *code != CleanupCode::NotAwaited)
        .collect()
}

impl RootTrace {
    pub(crate) fn started(
        &mut self,
        event: &ExecutionEvent<'_>,
        parent: Option<&ActivityTrace>,
    ) -> ActivityTrace {
        self.totals.count_started(event);
        let enclosing = parent.map_or(&self.caller, ActivityTrace::context);
        self.trace_under(enclosing, || spans::open(event, enclosing))
    }

    /// Opens and closes the call's span here, so that none is held for the
    /// calls of an invocation still to finish.
    pub(crate) fn call_finished(
        &mut self,
        event: &ExecutionEvent<'_>,
        finished: &FinishedCall<'_>,
        parent: Option<&ActivityTrace>,
    ) {
        self.totals.count_call(finished);
        let enclosing = parent.map_or(&self.caller, ActivityTrace::context);
        let call = self.trace_under(enclosing, || {
            spans::open_call(event, finished, enclosing, self.settings.disclosure)
        });
        self.finished(event, &call);
    }

    /// The trace of an activity under `enclosing`, with the span `open` answers
    /// where spans are on and a subscriber takes it.
    fn trace_under(&self, enclosing: &Span, open: impl FnOnce() -> Span) -> ActivityTrace {
        let span = self.settings.spans.then(open);
        ActivityTrace {
            span: span.filter(|span| !span.is_disabled()),
            enclosing: enclosing.clone(),
        }
    }

    pub(crate) fn finished(&self, event: &ExecutionEvent<'_>, activity: &ActivityTrace) {
        let ending = Ending::of(event);
        let disclosure = self.settings.disclosure;
        if let Some(span) = &activity.span {
            spans::record_ending(span, event, &ending, disclosure);
        }
        if self.settings.logs {
            let context = activity.context();
            if event.parent_activity_id().is_none() {
                logs::write_summary(context, event, &ending, &self.totals, disclosure);
            } else if let Some(failure) = &ending.failure {
                logs::write_failure(context, event, &ending, failure, disclosure);
            }
            for code in cleanup_problems(event) {
                logs::write_cleanup(context, event, code);
            }
        }
    }
}
