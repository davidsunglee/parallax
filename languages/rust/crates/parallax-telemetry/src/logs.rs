use parallax::{
    CleanupCode, CleanupOccasion, DatabaseErrorKind, ExecutionEvent, FailureDiagnostic,
    ResourceReport, RouteReadiness,
};
use tracing::{Level, Span, event};

use crate::ending::{Ending, EndingFailure};
use crate::trace::{Settings, Totals};
use crate::{LIFECYCLE_TARGET, RESOURCES_TARGET};

/// Writes one record at `$level`, which is one of those listed. `tracing` fixes
/// a record's level where it is written, so each needs an `event!` of its own.
macro_rules! record_at {
    ($level:expr, [$($listed:ident),+] or $last:ident, $fields:tt) => {
        match $level {
            $(Level::$listed => record_at!(@ Level::$listed, $fields),)+
            _ => record_at!(@ Level::$last, $fields),
        }
    };
    (@ $level:expr, { target: $target:expr, parent: $parent:expr, $($fields:tt)* }) => {
        event!(target: $target, parent: $parent, $level, $($fields)*)
    };
}

/// Writes what a root came to, as `event` finishes it.
pub(crate) fn write_summary(
    settings: &Settings,
    span: &Span,
    event: &ExecutionEvent<'_>,
    ending: &Ending<'_>,
    totals: &Totals,
) {
    let failure = ending.failure.as_ref();
    let diagnostic = failure.map(|failure| failure.diagnostic);
    let text = diagnostic.filter(|_| settings.disclosure.failure_text);
    let level = failure.map_or(Level::INFO, |_| Level::ERROR);
    record_at!(level, [ERROR] or INFO, {
        target: LIFECYCLE_TARGET,
        parent: span,
        "parallax.database" = &*settings.database,
        "parallax.execution_id" = %event.execution_id(),
        "parallax.activity_id" = event.activity_id(),
        "parallax.outcome" = ending.outcome,
        "parallax.attempts" = totals.attempts,
        "parallax.reads" = totals.reads,
        "parallax.flushes" = totals.flushes,
        "parallax.stream_batches" = totals.stream_batches,
        "parallax.database_calls" = totals.database_calls,
        "parallax.database_duration_ns" = totals.database_duration_ns,
        "parallax.returned_rows" = totals.returned_rows,
        "parallax.affected_rows" = totals.affected_rows,
        "error.type" = diagnostic.map(FailureDiagnostic::type_name),
        "parallax.error_code" = diagnostic.and_then(FailureDiagnostic::code),
        "parallax.cause_activity_id" = failure.and_then(|failure| failure.cause_activity_id),
        "exception.message" = text.map(FailureDiagnostic::message),
        "exception.stacktrace" = text.map(FailureDiagnostic::cause_chain),
        "{} {}", activity_name(event), ending.outcome
    });
}

/// A record of the failure that `$event` finishes an activity within a root
/// with, which has the fields every such record has beside its own.
macro_rules! failure_record {
    (
        $level:expr, $settings:expr, $span:expr, $event:expr, $ending:expr, $failure:expr,
        { $($fields:tt)* }
    ) => {{
        let text = $settings.disclosure.failure_text.then_some($failure.diagnostic);
        event!(
            target: LIFECYCLE_TARGET,
            parent: $span,
            $level,
            "parallax.database" = &*$settings.database,
            "parallax.execution_id" = %$event.execution_id(),
            "parallax.activity_id" = $event.activity_id(),
            "parallax.parent_activity_id" = $event.parent_activity_id(),
            "parallax.outcome" = $ending.outcome,
            "error.type" = $failure.diagnostic.type_name(),
            "parallax.error_code" = $failure.diagnostic.code(),
            "parallax.cause_activity_id" = $failure.cause_activity_id,
            "parallax.phase" = $failure.attempt.map(|attempt| attempt.phase().name()),
            "parallax.retry_eligible" = $failure.attempt.map(|attempt| attempt.retry_eligible()),
            "exception.message" = text.map(FailureDiagnostic::message),
            "exception.stacktrace" = text.map(FailureDiagnostic::cause_chain),
            $($fields)*
            "{} {}", activity_name($event), $ending.outcome
        )
    }};
}

/// Writes the failure `event` finishes an activity within a root with. The
/// root's summary tells of most again, but a retry may hide the one it follows.
pub(crate) fn write_failure(
    settings: &Settings,
    span: &Span,
    event: &ExecutionEvent<'_>,
    ending: &Ending<'_>,
    failure: &EndingFailure<'_>,
) {
    let database = failure.database;
    match (failure.rollback, failure.attempt) {
        (Some(rollback), _) => {
            write_failed_rollback(settings, span, event, ending, (failure, rollback));
        }
        (None, Some(attempt)) if attempt.retry_eligible() => {
            failure_record!(Level::WARN, settings, span, event, ending, failure, {});
        }
        _ => failure_record!(Level::DEBUG, settings, span, event, ending, failure, {
            "db.response.status_code" = database.and_then(|database| database.native_code()),
            "parallax.database_category" =
                database.and_then(|database| database.kind()).map(DatabaseErrorKind::name),
        }),
    }
}

/// As [`write_failure`], of an attempt whose rollback failed as well, which no
/// caller learns of.
fn write_failed_rollback(
    settings: &Settings,
    span: &Span,
    event: &ExecutionEvent<'_>,
    ending: &Ending<'_>,
    (failure, rollback): (&EndingFailure<'_>, &FailureDiagnostic),
) {
    let rollback_text = settings.disclosure.failure_text.then_some(rollback);
    failure_record!(Level::ERROR, settings, span, event, ending, failure, {
        "parallax.rollback_error_type" = rollback.type_name(),
        "parallax.rollback_error_code" = rollback.code(),
        "parallax.rollback_message" = rollback_text.map(FailureDiagnostic::message),
        "parallax.rollback_stacktrace" = rollback_text.map(FailureDiagnostic::cause_chain),
    });
}

/// Writes that a release met `code`, as `event` told.
pub(crate) fn write_cleanup(
    settings: &Settings,
    span: &Span,
    event: &ExecutionEvent<'_>,
    code: CleanupCode,
) {
    let report = ResourceReport::Cleanup {
        occasion: CleanupOccasion::Operation,
        code,
    };
    event!(
        target: RESOURCES_TARGET,
        parent: span,
        Level::WARN,
        "parallax.database" = &*settings.database,
        "parallax.execution_id" = %event.execution_id(),
        "parallax.activity_id" = event.activity_id(),
        "parallax.cleanup_code" = code.name(),
        "{report}"
    );
}

/// Writes what no handler was told of `database`, which stands under no span: an
/// operation it may be reported during has no more to do with it than any other.
pub(crate) fn write_report(database: &str, report: ResourceReport) {
    let (level, code, route, readiness) = match report {
        ResourceReport::Cleanup { code, .. } => (Level::WARN, Some(code.name()), None, None),
        ResourceReport::Readiness { route, readiness } => {
            let level = match readiness {
                RouteReadiness::Verified => Level::INFO,
                RouteReadiness::Pending | RouteReadiness::Refused => Level::WARN,
            };
            (level, None, Some(route.name()), Some(readiness.name()))
        }
    };
    record_at!(level, [WARN] or INFO, {
        target: RESOURCES_TARGET,
        parent: None,
        "parallax.database" = database,
        "parallax.cleanup_code" = code,
        "parallax.route" = route,
        "parallax.readiness" = readiness,
        "{report}"
    });
}

/// What a record calls the activity `event` finishes.
fn activity_name(event: &ExecutionEvent<'_>) -> &'static str {
    match event {
        ExecutionEvent::ReadFinished(_) => "read",
        ExecutionEvent::FlushFinished(_) => "flush",
        ExecutionEvent::DatabaseCallFinished(_) => "database call",
        ExecutionEvent::TransactionInvocationFinished(_) => "transaction",
        ExecutionEvent::TransactionAttemptFinished(_) => "transaction attempt",
        ExecutionEvent::StreamFinished(_) => "stream",
        ExecutionEvent::StreamBatchFinished(_) => "stream batch",
        _ => "acquisition",
    }
}
