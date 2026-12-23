use std::time::Duration;

use parallax::{
    AcquisitionOutcome, Category, Concurrency, DatabaseCallKind, Edition, ExecutionEvent,
    FailureDiagnostic, FallbackReason, ReadPolicy, RouteSelection,
};
use tracing::field::{Empty, display};
use tracing::{Level, Span, span};

use crate::LIFECYCLE_TARGET;
use crate::ending::{Ending, EndingFailure};
use crate::invocation::EndedInvocation;
use crate::query_text::QueryText;
use crate::trace::{Disclosure, InvocationTrace, Settings, nanoseconds};

/// A span of the activity `$event` is of, under `$parent`, which has the fields
/// every activity's has beside its own. `$settings` names the Database.
macro_rules! activity_span {
    ($name:literal, $settings:expr, $event:expr, $parent:expr, $($fields:tt)*) => {
        span!(
            target: LIFECYCLE_TARGET,
            parent: $parent,
            Level::INFO,
            $name,
            "parallax.database" = &*$settings.database,
            "parallax.execution_id" = %$event.execution_id(),
            "parallax.activity_id" = $event.activity_id(),
            "parallax.outcome" = Empty,
            "parallax.cause_activity_id" = Empty,
            "otel.status_code" = Empty,
            "error.type" = Empty,
            "parallax.error_code" = Empty,
            "exception.message" = Empty,
            "exception.stacktrace" = Empty,
            $($fields)*
        )
    };
}

/// The span of the activity `event` starts, which is no Database Call.
pub(crate) fn open(settings: &Settings, event: &ExecutionEvent<'_>, parent: &Span) -> Span {
    match event {
        ExecutionEvent::TransactionInvocationStarted(transaction) => activity_span!(
            "parallax.transaction_invocation",
            settings,
            event,
            parent,
            "parallax.access_mode" = transaction.access_mode().name(),
            "parallax.isolation" = transaction.isolation().name(),
            "parallax.concurrency" = transaction.concurrency().map(Concurrency::name),
            "parallax.max_retries" = transaction.retry_policy().max_retries(),
        ),
        ExecutionEvent::TransactionAttemptStarted(attempt) => activity_span!(
            "parallax.transaction_attempt",
            settings,
            event,
            parent,
            "parallax.edition" = attempt.edition().as_str(),
            "parallax.phase" = Empty,
            "parallax.retry_eligible" = Empty,
            "parallax.rollback_error_type" = Empty,
            "parallax.rollback_error_code" = Empty,
            "parallax.rollback_message" = Empty,
            "parallax.rollback_stacktrace" = Empty,
        ),
        ExecutionEvent::AcquisitionStarted(acquisition) => activity_span!(
            "parallax.acquisition",
            settings,
            event,
            parent,
            "parallax.read_policy" = acquisition.policy().map(ReadPolicy::name),
            "parallax.route" = Empty,
            "parallax.fallback" = Empty,
            "parallax.acquisition_reason" = Empty,
            "parallax.duration_ns" = Empty,
        ),
        ExecutionEvent::ReleaseStarted(_) => activity_span!(
            "parallax.release",
            settings,
            event,
            parent,
            "parallax.duration_ns" = Empty,
            "parallax.hold_duration_ns" = Empty,
        ),
        _ => open_operation(settings, event, parent),
    }
}

/// The span of a Read, a Flush, a stream or a page of one.
fn open_operation(settings: &Settings, event: &ExecutionEvent<'_>, parent: &Span) -> Span {
    match event {
        ExecutionEvent::ReadStarted(read) => activity_span!(
            "parallax.read", settings, event, parent,
            "parallax.target" = %read.target(),
            "parallax.purpose" = read.purpose().name(),
            "parallax.edition" = read.edition().map(Edition::as_str),
        ),
        ExecutionEvent::FlushStarted(flush) => activity_span!(
            "parallax.flush",
            settings,
            event,
            parent,
            "parallax.trigger" = flush.trigger().name(),
        ),
        ExecutionEvent::StreamStarted(stream) => activity_span!(
            "parallax.stream", settings, event, parent,
            "parallax.target" = %stream.target(),
            "parallax.purpose" = stream.purpose().name(),
            "parallax.batch_size" = stream.batch_size(),
            "parallax.edition" = stream.edition().map(Edition::as_str),
        ),
        _ => activity_span!("parallax.stream_batch", settings, event, parent,),
    }
}

/// The span of the invocation whose first Database Call `event` starts. It is
/// open until the last of its calls finishes, so it lasts as long as the database
/// took and the handlers of its calls' events with it.
pub(crate) fn open_invocation(
    settings: &Settings,
    event: &ExecutionEvent<'_>,
    kind: DatabaseCallKind,
    parent: &Span,
) -> Span {
    activity_span!(
        "parallax.database_invocation",
        settings,
        event,
        parent,
        "otel.kind" = "client",
        "db.query.text" = Empty,
        "db.operation.batch.size" = Empty,
        "db.response.status_code" = Empty,
        "parallax.database_category" = Empty,
        "parallax.target" = Empty,
        "parallax.call_kind" = kind.name(),
        "parallax.duration_ns" = Empty,
        "parallax.failed_call" = Empty,
        "parallax.returned_rows" = Empty,
        "parallax.affected_rows" = Empty,
    )
}

/// Records on the span of an invocation the `ending` of its call at `position`,
/// the first that did not complete.
pub(crate) fn record_shortfall(
    span: &Span,
    position: u64,
    ending: &Ending<'_>,
    disclosure: Disclosure,
) {
    span.record("parallax.failed_call", position);
    let failure = ending.failure.iter();
    failure.for_each(|failure| record_failure(span, failure, disclosure));
}

/// Records on `span` what the whole of its invocation came to.
pub(crate) fn record_invocation(
    span: &Span,
    ended: EndedInvocation,
    duration: Duration,
    invocation: &InvocationTrace,
) {
    span.record("parallax.outcome", ended.outcome);
    span.record("parallax.duration_ns", nanoseconds(duration));
    let batch = (ended.calls > 1).then_some(ended.calls);
    span.record("db.operation.batch.size", batch);
    let text = invocation.text.as_ref().map(QueryText::as_str);
    span.record("db.query.text", text);
    let target = invocation.target.as_ref().map(display);
    span.record("parallax.target", target);
    span.record("parallax.returned_rows", invocation.returned_rows);
    span.record("parallax.affected_rows", invocation.affected_rows);
}

/// Records on `span` how its activity ended, which `event` finishes.
pub(crate) fn record_ending(
    span: &Span,
    event: &ExecutionEvent<'_>,
    ending: &Ending<'_>,
    disclosure: Disclosure,
) {
    span.record("parallax.outcome", ending.outcome);
    match event {
        ExecutionEvent::AcquisitionFinished(acquisition) => {
            span.record("parallax.duration_ns", nanoseconds(acquisition.duration()));
            match acquisition.outcome() {
                AcquisitionOutcome::Acquired(selection) => record_selection(span, Some(selection)),
                AcquisitionOutcome::Failed(failure) => {
                    span.record("parallax.acquisition_reason", failure.reason().name());
                    record_selection(span, failure.selection());
                }
            }
        }
        ExecutionEvent::ReleaseFinished(release) => {
            span.record("parallax.duration_ns", nanoseconds(release.duration()));
            let held = nanoseconds(release.hold_duration());
            span.record("parallax.hold_duration_ns", held);
        }
        _ => {}
    }
    if let Some(failure) = &ending.failure {
        record_failure(span, failure, disclosure);
    }
}

fn record_selection(span: &Span, selection: Option<RouteSelection>) {
    let fallback = selection.and_then(|selection| selection.fallback);
    span.record(
        "parallax.route",
        selection.map(|selection| selection.route.name()),
    );
    span.record("parallax.fallback", fallback.map(FallbackReason::name));
}

fn record_failure(span: &Span, failure: &EndingFailure<'_>, disclosure: Disclosure) {
    let diagnostic = failure.diagnostic;
    span.record("otel.status_code", "ERROR");
    span.record("error.type", diagnostic.type_name());
    span.record("parallax.error_code", diagnostic.code());
    span.record("parallax.cause_activity_id", failure.cause_activity_id);
    if let Some(database) = failure.database {
        span.record("db.response.status_code", database.native_code());
        span.record(
            "parallax.database_category",
            database.category().map(Category::name),
        );
    }
    if let Some(attempt) = failure.attempt {
        span.record("parallax.phase", attempt.phase().name());
        span.record("parallax.retry_eligible", attempt.retry_eligible());
    }
    if let Some(rollback) = failure.rollback {
        span.record("parallax.rollback_error_type", rollback.type_name());
        span.record("parallax.rollback_error_code", rollback.code());
    }
    if disclosure.failure_text {
        span.record("exception.message", diagnostic.message());
        span.record("exception.stacktrace", diagnostic.cause_chain());
        let rollback = failure.rollback;
        span.record(
            "parallax.rollback_message",
            rollback.map(FailureDiagnostic::message),
        );
        span.record(
            "parallax.rollback_stacktrace",
            rollback.map(FailureDiagnostic::cause_chain),
        );
    }
}
