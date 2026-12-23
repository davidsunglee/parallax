//! A lifecycle provider that keeps what it is told, for tests that compare
//! exact events.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use parallax_core::{
    AcquisitionOutcome, ActivityFailure, AttemptFailure, BoxError, Category, DatabaseCallFinished,
    DatabaseCallOutcome, DatabaseFailureDiagnostic, Edition, EntityIdentity, ExecutionEvent,
    ExecutionId, FailureDiagnostic, FlushOutcome, HandlerError, LifecycleHandler,
    LifecycleProvider, ReadOutcome, ReadPurpose, ReleaseOutcome, ResourceReport, RootExecution,
    RouteSelection, Statement, StreamBatchOutcome, StreamOutcome, TransactionAttemptOutcome,
    TransactionInvocationOutcome, TransactionInvocationStarted,
};

/// A provider that accepts every root and records each event, handler failure
/// and resource report. A clone shares the record.
#[derive(Debug, Clone, Default)]
pub struct LifecycleRecorder(Arc<Mutex<Record>>);

#[derive(Debug, Default)]
struct Record {
    roots: Vec<RootExecution>,
    events: Vec<RecordedEvent>,
    handler_errors: Vec<HandlerError>,
    resource_reports: Vec<ResourceReport>,
}

impl LifecycleRecorder {
    fn record(&self) -> MutexGuard<'_, Record> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Each root the recorder was asked about, in the order asked.
    #[must_use]
    pub fn roots(&self) -> Vec<RootExecution> {
        self.record().roots.clone()
    }

    /// Each event of every root, in the order received.
    #[must_use]
    pub fn events(&self) -> Vec<RecordedEvent> {
        self.record().events.clone()
    }

    /// Each event as it displays, which leaves its fields out.
    #[must_use]
    pub fn transcript(&self) -> Vec<String> {
        self.record()
            .events
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    #[must_use]
    pub fn handler_errors(&self) -> Vec<HandlerError> {
        self.record().handler_errors.clone()
    }

    #[must_use]
    pub fn resource_reports(&self) -> Vec<ResourceReport> {
        self.record().resource_reports.clone()
    }
}

impl LifecycleProvider for LifecycleRecorder {
    fn open(&self, root: &RootExecution) -> Result<Option<Box<dyn LifecycleHandler>>, BoxError> {
        self.record().roots.push(root.clone());
        let recorder = self.clone();
        Ok(Some(Box::new(move |event: &ExecutionEvent<'_>| {
            recorder.record().events.push(RecordedEvent::of(event));
            Ok(())
        })))
    }

    fn report_handler_error(&self, error: &HandlerError) {
        self.record().handler_errors.push(error.clone());
    }

    fn report_resource(&self, report: &ResourceReport) {
        self.record().resource_reports.push(*report);
    }
}

/// One event, detached from what it borrowed: its transition, where it stands
/// in its root, the statement of a Database Call, and what else it carried as
/// text by name, each value of core's vocabularies in core's spelling.
///
/// It displays as `acquisitionStarted 2<1`: its transition, its activity and
/// that one's parent, then its outcome where it has one, and the activity
/// that caused it to fail where one did.
#[derive(Debug, Clone, PartialEq)]
pub struct RecordedEvent {
    pub transition: &'static str,
    pub execution_id: ExecutionId,
    pub sequence: u64,
    pub activity_id: u64,
    pub parent_activity_id: Option<u64>,
    pub statement: Option<Statement>,
    pub fields: BTreeMap<&'static str, String>,
}

impl fmt::Display for RecordedEvent {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{} {}", self.transition, self.activity_id)?;
        if let Some(parent) = self.parent_activity_id {
            write!(formatter, "<{parent}")?;
        }
        if let Some(outcome) = self.field("outcome") {
            write!(formatter, " {outcome}")?;
        }
        match self.field("causeActivityId") {
            Some(cause) => write!(formatter, " caused by {cause}"),
            None => Ok(()),
        }
    }
}

type Fields = Vec<(&'static str, String)>;

impl RecordedEvent {
    #[must_use]
    pub fn of(event: &ExecutionEvent<'_>) -> Self {
        let (transition, fields) = described(event);
        Self {
            transition,
            execution_id: event.execution_id(),
            sequence: event.sequence(),
            activity_id: event.activity_id(),
            parent_activity_id: event.parent_activity_id(),
            statement: statement(event).cloned(),
            fields: fields.into_iter().collect(),
        }
    }

    #[must_use]
    pub fn field(&self, name: &str) -> Option<&str> {
        self.fields.get(name).map(String::as_str)
    }

    /// The nanoseconds the field `name` counts.
    #[must_use]
    pub fn nanos(&self, name: &str) -> Option<u128> {
        self.field(name).and_then(|text| text.parse().ok())
    }
}

fn statement<'a>(event: &ExecutionEvent<'a>) -> Option<&'a Statement> {
    match event {
        ExecutionEvent::DatabaseCallStarted(event) => Some(event.statement()),
        ExecutionEvent::DatabaseCallFinished(event) => Some(event.statement()),
        _ => None,
    }
}

/// The transition of `event`, and what it carries beyond where it stands and
/// its statement.
fn described(event: &ExecutionEvent<'_>) -> (&'static str, Fields) {
    match event {
        ExecutionEvent::ReadStarted(event) => (
            "readStarted",
            asked(event.target(), event.purpose(), event.edition()),
        ),
        ExecutionEvent::ReadFinished(event) => (
            "readFinished",
            match event.outcome() {
                ReadOutcome::Completed => outcome("completed"),
                ReadOutcome::Failed(failure) => activity_failure("failed", failure),
            },
        ),
        ExecutionEvent::FlushStarted(event) => (
            "flushStarted",
            vec![("trigger", event.trigger().name().to_owned())],
        ),
        ExecutionEvent::FlushFinished(event) => (
            "flushFinished",
            match event.outcome() {
                FlushOutcome::Completed => outcome("completed"),
                FlushOutcome::Failed(failure) => activity_failure("failed", failure),
            },
        ),
        ExecutionEvent::DatabaseCallStarted(event) => (
            "databaseCallStarted",
            vec![
                ("target", event.target().to_string()),
                ("kind", event.kind().name().to_owned()),
            ],
        ),
        ExecutionEvent::DatabaseCallFinished(event) => ("databaseCallFinished", answered(event)),
        ExecutionEvent::TransactionInvocationStarted(event) => {
            ("transactionInvocationStarted", invoked(event))
        }
        ExecutionEvent::TransactionInvocationFinished(event) => (
            "transactionInvocationFinished",
            match event.outcome() {
                TransactionInvocationOutcome::Committed => outcome("committed"),
                TransactionInvocationOutcome::Failed(failure) => {
                    activity_failure("failed", failure)
                }
            },
        ),
        ExecutionEvent::TransactionAttemptStarted(event) => (
            "transactionAttemptStarted",
            vec![("edition", event.edition().to_string())],
        ),
        ExecutionEvent::TransactionAttemptFinished(event) => {
            ("transactionAttemptFinished", attempted(event.outcome()))
        }
        ExecutionEvent::StreamStarted(event) => (
            "streamStarted",
            with(
                asked(event.target(), event.purpose(), event.edition()),
                [("batchSize", event.batch_size().to_string())],
            ),
        ),
        ExecutionEvent::StreamFinished(event) => (
            "streamFinished",
            match event.outcome() {
                StreamOutcome::Exhausted => outcome("exhausted"),
                StreamOutcome::ClosedEarly => outcome("closedEarly"),
                StreamOutcome::Failed(failure) => activity_failure("failed", failure),
            },
        ),
        ExecutionEvent::StreamBatchStarted(_) => ("streamBatchStarted", Vec::new()),
        ExecutionEvent::StreamBatchFinished(event) => (
            "streamBatchFinished",
            match event.outcome() {
                StreamBatchOutcome::Completed => outcome("completed"),
                StreamBatchOutcome::Failed(failure) => activity_failure("failed", failure),
            },
        ),
        ExecutionEvent::AcquisitionStarted(event) => {
            let policy = event.policy().map(|policy| policy.name().to_owned());
            (
                "acquisitionStarted",
                with([], policy.map(|policy| ("policy", policy))),
            )
        }
        ExecutionEvent::AcquisitionFinished(event) => (
            "acquisitionFinished",
            with(
                acquired(event.outcome()),
                [("durationNs", nanos(event.duration()))],
            ),
        ),
        ExecutionEvent::ReleaseStarted(_) => ("releaseStarted", Vec::new()),
        ExecutionEvent::ReleaseFinished(event) => (
            "releaseFinished",
            vec![
                cleanup(event.cleanup()),
                ("durationNs", nanos(event.duration())),
                ("holdDurationNs", nanos(event.hold_duration())),
            ],
        ),
    }
}

/// What a read or a stream asks for, and the edition of one that is a root.
fn asked(target: &EntityIdentity, purpose: ReadPurpose, edition: Option<&Edition>) -> Fields {
    let fields = [
        ("target", target.to_string()),
        ("purpose", purpose.name().to_owned()),
    ];
    with(
        fields,
        edition.map(|edition| ("edition", edition.to_string())),
    )
}

fn invoked(invocation: &TransactionInvocationStarted) -> Fields {
    let preferred = invocation
        .concurrency()
        .map(|preferred| ("concurrency", preferred.name().to_owned()));
    let retry = invocation.retry_policy();
    let fields = [
        ("accessMode", invocation.access_mode().name().to_owned()),
        ("isolation", invocation.isolation().name().to_owned()),
        ("maxRetries", retry.max_retries().to_string()),
        ("retryDeadlocks", retry.retry_deadlocks().to_string()),
        (
            "retryOptimisticConflicts",
            retry.retry_optimistic_conflicts().to_string(),
        ),
        (
            "retryTemporalConflicts",
            retry.retry_temporal_conflicts().to_string(),
        ),
        (
            "retryExclusionConflicts",
            retry.retry_exclusion_conflicts().to_string(),
        ),
        ("baseDelayNs", nanos(retry.backoff().base_delay())),
        ("maxDelayNs", nanos(retry.backoff().max_delay())),
    ];
    with(fields, preferred)
}

fn answered(call: &DatabaseCallFinished<'_>) -> Fields {
    let answer = match call.outcome() {
        DatabaseCallOutcome::ReadCompleted { returned_rows } => {
            counted("readCompleted", ("returnedRows", returned_rows))
        }
        DatabaseCallOutcome::WriteCompleted { affected_rows } => {
            counted("writeCompleted", ("affectedRows", affected_rows))
        }
        DatabaseCallOutcome::WriteRowsCompleted { returned_rows } => {
            counted("writeRowsCompleted", ("returnedRows", returned_rows))
        }
        DatabaseCallOutcome::Failed(failure) => call_failure("failed", failure),
        DatabaseCallOutcome::NotExecuted => outcome("notExecuted"),
        DatabaseCallOutcome::Unconfirmed(failure) => call_failure("unconfirmed", failure),
    };
    let shared = call.shared_timing_id().map(|id| id.to_string());
    with(answer, [("durationNs", nanos(call.duration()))])
        .into_iter()
        .chain(shared.map(|id| ("sharedTimingId", id)))
        .collect()
}

fn attempted(ended: TransactionAttemptOutcome<'_>) -> Fields {
    match ended {
        TransactionAttemptOutcome::Committed => outcome("committed"),
        TransactionAttemptOutcome::RolledBack(failure) => attempt_failure("rolledBack", failure),
        TransactionAttemptOutcome::RollbackFailed { trigger, rollback } => {
            let code = rollback
                .code()
                .map(|code| ("rollbackCode", code.to_owned()));
            with(attempt_failure("rollbackFailed", trigger), code)
        }
        TransactionAttemptOutcome::BeginFailed(failure) => activity_failure("beginFailed", failure),
    }
}

fn acquired(answer: AcquisitionOutcome<'_>) -> Fields {
    match answer {
        AcquisitionOutcome::Acquired(route) => with(outcome("acquired"), selection(route)),
        AcquisitionOutcome::Failed(failure) => failed("failed", failure.diagnostic())
            .into_iter()
            .chain([("reason", failure.reason().name().to_owned())])
            .chain(failure.selection().into_iter().flat_map(selection))
            .chain(failure.cleanup().map(cleanup))
            .collect(),
    }
}

fn with(
    fields: impl IntoIterator<Item = (&'static str, String)>,
    more: impl IntoIterator<Item = (&'static str, String)>,
) -> Fields {
    fields.into_iter().chain(more).collect()
}

fn nanos(duration: Duration) -> String {
    duration.as_nanos().to_string()
}

fn outcome(name: &str) -> Fields {
    vec![("outcome", name.to_owned())]
}

fn selection(route: RouteSelection) -> Fields {
    let fallback = route.fallback.map(|reason| reason.name().to_owned());
    [("route", route.route.to_string())]
        .into_iter()
        .chain(fallback.map(|reason| ("fallback", reason)))
        .collect()
}

/// How a release ended, then each condition it met as `phase/code`.
fn cleanup(release: &ReleaseOutcome) -> (&'static str, String) {
    let conditions = release
        .issues()
        .iter()
        .map(|issue| format!(" {}/{}", issue.code().phase().name(), issue.code().name()));
    let text = std::iter::once(release.disposition().name().to_owned())
        .chain(conditions)
        .collect();
    ("cleanup", text)
}

fn counted(name: &str, (rows, count): (&'static str, u64)) -> Fields {
    with(outcome(name), [(rows, count.to_string())])
}

fn failed(outcome: &str, diagnostic: &FailureDiagnostic) -> Fields {
    [
        ("outcome", outcome.to_owned()),
        ("type", diagnostic.type_name().to_owned()),
        ("message", diagnostic.message().to_owned()),
        ("causeChain", diagnostic.cause_chain().to_owned()),
    ]
    .into_iter()
    .chain(diagnostic.code().map(|code| ("code", code.to_owned())))
    .collect()
}

fn call_failure(outcome: &str, failure: DatabaseFailureDiagnostic<'_>) -> Fields {
    let category = failure.category().map(Category::name);
    let code = failure.native_code();
    failed(outcome, failure.failure())
        .into_iter()
        .chain(category.map(|category| ("category", category.to_owned())))
        .chain(code.map(|code| ("nativeCode", code.to_owned())))
        .collect()
}

fn activity_failure(outcome: &str, failure: ActivityFailure<'_>) -> Fields {
    let cause = failure.cause_activity_id().map(|id| id.to_string());
    failed(outcome, failure.diagnostic())
        .into_iter()
        .chain(cause.map(|id| ("causeActivityId", id)))
        .collect()
}

fn attempt_failure(outcome: &str, failure: AttemptFailure<'_>) -> Fields {
    activity_failure(outcome, failure.failure())
        .into_iter()
        .chain([
            ("phase", failure.phase().name().to_owned()),
            ("retryEligible", failure.retry_eligible().to_string()),
        ])
        .collect()
}
