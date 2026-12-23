use std::sync::Arc;
use std::time::Duration;

use parallax::{
    AcquisitionOutcome, DatabaseCallStarted, EntityIdentity, ExecutionEvent, ReleaseOutcome,
};
use tracing::Span;
use tracing::dispatcher::{Dispatch, get_default, with_default};
use tracing::subscriber::NoSubscriber;

use crate::ending::Ending;
use crate::invocation::FinishedCall;
use crate::query_text::QueryText;
use crate::{logs, spans};

/// Which of the `tracing` signals to give, of which Database, and what the text
/// in them may say.
#[derive(Debug, Clone)]
pub(crate) struct Settings {
    /// What the application calls the Database.
    pub(crate) database: Arc<str>,
    pub(crate) logs: bool,
    pub(crate) spans: bool,
    pub(crate) disclosure: Disclosure,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Disclosure {
    pub(crate) statement_text: bool,
    pub(crate) failure_text: bool,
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

/// The span of an open invocation, and what its calls so far leave to say on it.
pub(crate) struct InvocationTrace {
    activity: ActivityTrace,
    /// The entity every call named, or `None` once two differed.
    pub(crate) target: Option<EntityIdentity>,
    /// `None` where statements are not shown.
    pub(crate) text: Option<QueryText>,
    pub(crate) returned_rows: Option<u64>,
    pub(crate) affected_rows: Option<u64>,
}

impl InvocationTrace {
    pub(crate) fn another_started(&mut self, call: &DatabaseCallStarted<'_>) {
        if self.target.as_ref() != Some(call.target()) {
            self.target = None;
        }
        if let Some(text) = &mut self.text {
            text.add(call.statement().sql());
        }
    }

    fn count_rows(&mut self, finished: &FinishedCall<'_>) {
        let more = |rows: Option<u64>, of_call: Option<u64>| {
            of_call.map_or(rows, |of_call| Some(rows.unwrap_or(0) + of_call))
        };
        self.returned_rows = more(self.returned_rows, finished.returned_rows());
        self.affected_rows = more(self.affected_rows, finished.affected_rows());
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
        if finished.ended.is_some() {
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
        self.on_its_subscriber(|| {
            self.trace_under(enclosing, || spans::open(&self.settings, event, enclosing))
        })
    }

    /// The trace of the invocation `call` is the first of.
    pub(crate) fn invocation_started(
        &self,
        event: &ExecutionEvent<'_>,
        call: &DatabaseCallStarted<'_>,
        parent: Option<&ActivityTrace>,
    ) -> InvocationTrace {
        let enclosing = parent.map_or(&self.caller.0, ActivityTrace::context);
        let settings = &self.settings;
        InvocationTrace {
            activity: self.on_its_subscriber(|| {
                self.trace_under(enclosing, || {
                    spans::open_invocation(settings, event, call.kind(), enclosing)
                })
            }),
            target: Some(call.target().clone()),
            text: settings
                .disclosure
                .statement_text
                .then(|| QueryText::of(call.statement().sql())),
            returned_rows: None,
            affected_rows: None,
        }
    }

    pub(crate) fn call_finished(
        &mut self,
        event: &ExecutionEvent<'_>,
        finished: &FinishedCall<'_>,
        invocation: &mut InvocationTrace,
    ) {
        self.totals.count_call(finished);
        invocation.count_rows(finished);
        self.on_its_subscriber(|| {
            let ending = Ending::of(event);
            let span = &invocation.activity.span.0;
            if let Some(position) = finished.first_shortfall {
                spans::record_shortfall(span, position, &ending, self.settings.disclosure);
            }
            self.write_records(event, &ending, &invocation.activity);
            if let Some(ended) = finished.ended {
                spans::record_invocation(span, ended, finished.call.duration(), invocation);
            }
        });
    }

    pub(crate) fn finished(&self, event: &ExecutionEvent<'_>, activity: &ActivityTrace) {
        self.on_its_subscriber(|| {
            let ending = Ending::of(event);
            spans::record_ending(&activity.span.0, event, &ending, self.settings.disclosure);
            self.write_records(event, &ending, activity);
        });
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

    /// Writes what the log says of `event`, which finishes with `ending` under
    /// `activity`.
    fn write_records(
        &self,
        event: &ExecutionEvent<'_>,
        ending: &Ending<'_>,
        activity: &ActivityTrace,
    ) {
        let settings = &self.settings;
        if settings.logs {
            let context = activity.context();
            if event.parent_activity_id().is_none() {
                logs::write_summary(settings, context, event, ending, &self.totals);
            } else if let Some(failure) = &ending.failure {
                logs::write_failure(settings, context, event, ending, failure);
            }
            for code in cleanup_of(event)
                .into_iter()
                .flat_map(ReleaseOutcome::problems)
            {
                logs::write_cleanup(settings, context, event, code);
            }
        }
    }
}
