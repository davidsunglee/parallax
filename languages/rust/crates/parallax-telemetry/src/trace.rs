use std::time::Duration;

use parallax::{AcquisitionOutcome, ExecutionEvent, ReleaseOutcome};
use tracing::Span;
use tracing::dispatcher::{Dispatch, get_default, with_default};
use tracing::subscriber::NoSubscriber;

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
    /// What traces a root, whose spans and records go to the subscriber that is
    /// current here and stand under its current span.
    pub(crate) fn open(&self) -> Option<RootTrace> {
        (self.logs || self.spans).then(|| RootTrace {
            settings: self.clone(),
            subscriber: get_default(Dispatch::clone),
            caller: HeldSpan(Span::current()),
            totals: Totals::default(),
        })
    }
}

/// The spans and log records of one root.
pub(crate) struct RootTrace {
    settings: Settings,
    /// Whose spans these are. No other subscriber knows them, and one that is
    /// given another's as a parent may panic.
    subscriber: Dispatch,
    caller: HeldSpan,
    totals: Totals,
}

/// A span that is let go of with its own subscriber current, since a registry
/// closes a span's parent on whichever subscriber is.
struct HeldSpan(Span);

impl Drop for HeldSpan {
    fn drop(&mut self) {
        let span = std::mem::replace(&mut self.0, Span::none());
        let subscriber = span.with_subscriber(|(_, subscriber)| subscriber.clone());
        match subscriber {
            Some(subscriber) => with_default(&subscriber, || drop(span)),
            None => drop(span),
        }
    }
}

/// The span of one open activity, or where one would stand.
pub(crate) struct ActivityTrace {
    /// Disabled where spans are off or the subscriber refused it. A disabled one
    /// may still tell a `log` logger what is recorded on it.
    span: HeldSpan,
    /// What encloses the activity: the nearest activity whose span is enabled,
    /// or the caller.
    enclosing: HeldSpan,
}

impl ActivityTrace {
    /// What the activity's records and the spans of its children stand under.
    fn context(&self) -> &Span {
        if self.span.0.is_disabled() {
            &self.enclosing.0
        } else {
            &self.span.0
        }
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

/// What the release established that `event` tells of. The Database reports its
/// problems nowhere else, since a handler received the event.
fn cleanup_of<'e>(event: &ExecutionEvent<'e>) -> Option<&'e ReleaseOutcome> {
    match event {
        ExecutionEvent::ReleaseFinished(release) => Some(release.cleanup()),
        ExecutionEvent::AcquisitionFinished(acquisition) => match acquisition.outcome() {
            AcquisitionOutcome::Failed(failure) => failure.cleanup(),
            AcquisitionOutcome::Acquired(_) => None,
        },
        _ => None,
    }
}

impl RootTrace {
    /// Runs `emit` with the root's subscriber current. Where no subscriber is, or
    /// was as the root opened, it sets none, since `tracing` stops writing to
    /// `log` for good once a process has set one.
    fn on_its_subscriber<T>(&self, emit: impl FnOnce() -> T) -> T {
        let is_none = |subscriber: &Dispatch| subscriber.is::<NoSubscriber>();
        if is_none(&self.subscriber) && get_default(is_none) {
            emit()
        } else {
            with_default(&self.subscriber, emit)
        }
    }

    pub(crate) fn started(
        &mut self,
        event: &ExecutionEvent<'_>,
        parent: Option<&ActivityTrace>,
    ) -> ActivityTrace {
        self.totals.count_started(event);
        let enclosing = parent.map_or(&self.caller.0, ActivityTrace::context);
        self.on_its_subscriber(|| self.trace_under(enclosing, || spans::open(event, enclosing)))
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
        let enclosing = parent.map_or(&self.caller.0, ActivityTrace::context);
        self.on_its_subscriber(|| {
            let call = self.trace_under(enclosing, || {
                spans::open_call(event, finished, enclosing, self.settings.disclosure)
            });
            self.write_ending(event, &call);
        });
    }

    pub(crate) fn finished(&self, event: &ExecutionEvent<'_>, activity: &ActivityTrace) {
        self.on_its_subscriber(|| self.write_ending(event, activity));
    }

    /// The trace of an activity under `enclosing`, with the span `open` answers
    /// where spans are on.
    fn trace_under(&self, enclosing: &Span, open: impl FnOnce() -> Span) -> ActivityTrace {
        let span = if self.settings.spans {
            open()
        } else {
            Span::none()
        };
        ActivityTrace {
            span: HeldSpan(span),
            enclosing: HeldSpan(enclosing.clone()),
        }
    }

    fn write_ending(&self, event: &ExecutionEvent<'_>, activity: &ActivityTrace) {
        let ending = Ending::of(event);
        let disclosure = self.settings.disclosure;
        spans::record_ending(&activity.span.0, event, &ending, disclosure);
        if self.settings.logs {
            let context = activity.context();
            if event.parent_activity_id().is_none() {
                logs::write_summary(context, event, &ending, &self.totals, disclosure);
            } else if let Some(failure) = &ending.failure {
                logs::write_failure(context, event, &ending, failure, disclosure);
            }
            for code in cleanup_of(event)
                .into_iter()
                .flat_map(ReleaseOutcome::problems)
            {
                logs::write_cleanup(context, event, code);
            }
        }
    }
}
