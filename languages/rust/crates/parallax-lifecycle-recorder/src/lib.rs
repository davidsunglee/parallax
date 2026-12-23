//! A lifecycle provider that keeps what it is told, for tests that compare
//! exact events.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use parallax_core::{
    AcquisitionOutcome, ActivityFailure, AttemptFailure, BoxError, Category, CleanupCode,
    CleanupIssue, DatabaseCallFinished, DatabaseCallOutcome, DatabaseFailureDiagnostic, Edition,
    EntityIdentity, ExecutionEvent, ExecutionId, FailureDiagnostic, FlushOutcome, HandlerError,
    LifecycleHandler, LifecycleProvider, ReadOutcome, ReadPurpose, ReleaseDisposition,
    ReleaseOutcome, ResourceReport, RetryPolicy, RootExecution, RouteSelection, Statement,
    StreamBatchOutcome, StreamOutcome, TransactionAttemptOutcome, TransactionInvocationOutcome,
    TransactionInvocationStarted,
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
/// in its root, the statement of a Database Call, and what else it carried by
/// name.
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
    pub fields: BTreeMap<&'static str, FieldValue>,
}

/// What an event carried under one name.
#[derive(Debug, Clone, PartialEq)]
pub enum FieldValue {
    /// A text, or a value of one of core's vocabularies in core's spelling.
    Text(String),
    /// An amount, or the ID of an activity or of a shared timing.
    Count(u64),
    Flag(bool),
    Duration(Duration),
    RetryPolicy(RetryPolicy),
    /// How a release ended, and each condition it met, in the order met.
    Cleanup(ReleaseDisposition, Vec<CleanupCode>),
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
        match self.count("causeActivityId") {
            Some(cause) => write!(formatter, " caused by {cause}"),
            None => Ok(()),
        }
    }
}

type Field = (&'static str, FieldValue);
type Fields = Vec<Field>;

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

    /// The text of the field `name`, where it is one.
    #[must_use]
    pub fn field(&self, name: &str) -> Option<&str> {
        match self.fields.get(name)? {
            FieldValue::Text(text) => Some(text),
            _ => None,
        }
    }

    /// The count of the field `name`, where it is one.
    #[must_use]
    pub fn count(&self, name: &str) -> Option<u64> {
        match self.fields.get(name)? {
            FieldValue::Count(count) => Some(*count),
            _ => None,
        }
    }

    /// The flag of the field `name`, where it is one.
    #[must_use]
    pub fn flag(&self, name: &str) -> Option<bool> {
        match self.fields.get(name)? {
            FieldValue::Flag(flag) => Some(*flag),
            _ => None,
        }
    }

    /// The duration of the field `name`, where it is one.
    #[must_use]
    pub fn duration(&self, name: &str) -> Option<Duration> {
        match self.fields.get(name)? {
            FieldValue::Duration(duration) => Some(*duration),
            _ => None,
        }
    }

    /// How the release the event tells of ended, and each condition it met.
    #[must_use]
    pub fn cleanup(&self) -> Option<(ReleaseDisposition, &[CleanupCode])> {
        match self.fields.get("cleanup")? {
            FieldValue::Cleanup(disposition, issues) => Some((*disposition, issues)),
            _ => None,
        }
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
            vec![("trigger", text(event.trigger().name()))],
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
                ("target", text(event.target().to_string())),
                ("kind", text(event.kind().name())),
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
            vec![("edition", text(event.edition().to_string()))],
        ),
        ExecutionEvent::TransactionAttemptFinished(event) => {
            ("transactionAttemptFinished", attempted(event.outcome()))
        }
        ExecutionEvent::StreamStarted(event) => (
            "streamStarted",
            with(
                asked(event.target(), event.purpose(), event.edition()),
                [("batchSize", FieldValue::Count(event.batch_size()))],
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
            let policy = event.policy().map(|policy| text(policy.name()));
            (
                "acquisitionStarted",
                with([], policy.map(|policy| ("policy", policy))),
            )
        }
        ExecutionEvent::AcquisitionFinished(event) => (
            "acquisitionFinished",
            with(
                acquired(event.outcome()),
                [("duration", FieldValue::Duration(event.duration()))],
            ),
        ),
        ExecutionEvent::ReleaseStarted(_) => ("releaseStarted", Vec::new()),
        ExecutionEvent::ReleaseFinished(event) => (
            "releaseFinished",
            vec![
                cleanup(event.cleanup()),
                ("duration", FieldValue::Duration(event.duration())),
                ("holdDuration", FieldValue::Duration(event.hold_duration())),
            ],
        ),
    }
}

/// What a read or a stream asks for, and the edition of one that is a root.
fn asked(target: &EntityIdentity, purpose: ReadPurpose, edition: Option<&Edition>) -> Fields {
    let fields = [
        ("target", text(target.to_string())),
        ("purpose", text(purpose.name())),
    ];
    with(
        fields,
        edition.map(|edition| ("edition", text(edition.to_string()))),
    )
}

fn invoked(invocation: &TransactionInvocationStarted) -> Fields {
    let preferred = invocation
        .concurrency()
        .map(|preferred| ("concurrency", text(preferred.name())));
    let fields = [
        ("accessMode", text(invocation.access_mode().name())),
        ("isolation", text(invocation.isolation().name())),
        (
            "retryPolicy",
            FieldValue::RetryPolicy(invocation.retry_policy()),
        ),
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
    let shared = call.shared_timing_id().map(FieldValue::Count);
    with(
        answer,
        [("duration", FieldValue::Duration(call.duration()))],
    )
    .into_iter()
    .chain(shared.map(|id| ("sharedTimingId", id)))
    .collect()
}

fn attempted(ended: TransactionAttemptOutcome<'_>) -> Fields {
    match ended {
        TransactionAttemptOutcome::Committed => outcome("committed"),
        TransactionAttemptOutcome::RolledBack(failure) => attempt_failure("rolledBack", failure),
        TransactionAttemptOutcome::RollbackFailed { trigger, rollback } => {
            let code = rollback.code().map(|code| ("rollbackCode", text(code)));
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
            .chain([("reason", text(failure.reason().name()))])
            .chain(failure.selection().into_iter().flat_map(selection))
            .chain(failure.cleanup().map(cleanup))
            .collect(),
    }
}

fn with(fields: impl IntoIterator<Item = Field>, more: impl IntoIterator<Item = Field>) -> Fields {
    fields.into_iter().chain(more).collect()
}

fn text(text: impl Into<String>) -> FieldValue {
    FieldValue::Text(text.into())
}

fn outcome(name: &str) -> Fields {
    vec![("outcome", text(name))]
}

fn selection(route: RouteSelection) -> Fields {
    let fallback = route.fallback.map(|reason| text(reason.name()));
    [("route", text(route.route.to_string()))]
        .into_iter()
        .chain(fallback.map(|reason| ("fallback", reason)))
        .collect()
}

fn cleanup(release: &ReleaseOutcome) -> Field {
    let issues = release.issues().iter().map(CleanupIssue::code).collect();
    (
        "cleanup",
        FieldValue::Cleanup(release.disposition(), issues),
    )
}

fn counted(name: &str, (rows, count): (&'static str, u64)) -> Fields {
    with(outcome(name), [(rows, FieldValue::Count(count))])
}

fn failed(outcome: &str, diagnostic: &FailureDiagnostic) -> Fields {
    [
        ("outcome", text(outcome)),
        ("type", text(diagnostic.type_name())),
        ("message", text(diagnostic.message())),
        ("causeChain", text(diagnostic.cause_chain())),
    ]
    .into_iter()
    .chain(diagnostic.code().map(|code| ("code", text(code))))
    .collect()
}

fn call_failure(outcome: &str, failure: DatabaseFailureDiagnostic<'_>) -> Fields {
    let category = failure.category().map(Category::name);
    let code = failure.native_code();
    failed(outcome, failure.failure())
        .into_iter()
        .chain(category.map(|category| ("category", text(category))))
        .chain(code.map(|code| ("nativeCode", text(code))))
        .collect()
}

fn activity_failure(outcome: &str, failure: ActivityFailure<'_>) -> Fields {
    let cause = failure.cause_activity_id().map(FieldValue::Count);
    failed(outcome, failure.diagnostic())
        .into_iter()
        .chain(cause.map(|id| ("causeActivityId", id)))
        .collect()
}

fn attempt_failure(outcome: &str, failure: AttemptFailure<'_>) -> Fields {
    activity_failure(outcome, failure.failure())
        .into_iter()
        .chain([
            ("phase", text(failure.phase().name())),
            ("retryEligible", FieldValue::Flag(failure.retry_eligible())),
        ])
        .collect()
}
