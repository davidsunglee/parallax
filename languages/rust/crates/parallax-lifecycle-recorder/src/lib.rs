//! A lifecycle provider that keeps what it is told, for tests that compare
//! exact events.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use parallax_core::{
    ActivityFailure, AttemptFailure, BoxError, CleanupCode, CleanupIssue,
    ConnectionAcquisitionOutcome, ConnectionReleaseDisposition, ConnectionReleaseOutcome,
    DatabaseCallFinished, DatabaseCallOutcome, DatabaseErrorKind, DatabaseFailureDiagnostic,
    EntityIdentity, ExecutionEvent, ExecutionId, FailureDiagnostic, FlushOutcome, LifecycleHandler,
    LifecycleHandlerError, LifecycleProvider, ModelEdition, ReadOutcome, ReadPurpose,
    ResourceReport, RetryPolicy, RootExecution, RouteSelection, Statement, StreamOutcome,
    StreamPageOutcome, TransactionAttemptOutcome, TransactionInvocationOutcome,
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
    handler_errors: Vec<LifecycleHandlerError>,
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
    pub fn handler_errors(&self) -> Vec<LifecycleHandlerError> {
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

    fn report_handler_error(&self, error: &LifecycleHandlerError) {
        self.record().handler_errors.push(error.clone());
    }

    fn report_resource(&self, report: &ResourceReport) {
        self.record().resource_reports.push(*report);
    }
}

/// One event, detached from what it borrowed: its transition, where it stands
/// in its root, the statement of a Database Call, and what else it carried by
/// field.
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
    pub fields: BTreeMap<EventField, FieldValue>,
}

/// What an event can carry beyond its place in its root and its statement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum EventField {
    AccessMode,
    AffectedRows,
    BatchSize,
    Category,
    CauseActivityId,
    CauseChain,
    Cleanup,
    Code,
    Concurrency,
    Duration,
    Edition,
    Fallback,
    HoldDuration,
    Isolation,
    Kind,
    Message,
    NativeCode,
    Outcome,
    Phase,
    Policy,
    Purpose,
    Reason,
    RetryEligible,
    RetryPolicy,
    ReturnedRows,
    RollbackCode,
    Route,
    SharedTimingId,
    Target,
    Trigger,
    Type,
}

impl EventField {
    /// The field's name in core's spelling.
    #[must_use]
    pub const fn name(self) -> &'static str {
        self.declared().0
    }

    /// The field's name, and the one type of value it holds.
    const fn declared(self) -> (&'static str, FieldType) {
        match self {
            Self::AccessMode => ("accessMode", FieldType::Text),
            Self::AffectedRows => ("affectedRows", FieldType::Count),
            Self::BatchSize => ("batchSize", FieldType::Count),
            Self::Category => ("category", FieldType::Text),
            Self::CauseActivityId => ("causeActivityId", FieldType::Count),
            Self::CauseChain => ("causeChain", FieldType::Text),
            Self::Cleanup => ("cleanup", FieldType::Cleanup),
            Self::Code => ("code", FieldType::Text),
            Self::Concurrency => ("concurrency", FieldType::Text),
            Self::Duration => ("duration", FieldType::Duration),
            Self::Edition => ("edition", FieldType::Text),
            Self::Fallback => ("fallback", FieldType::Text),
            Self::HoldDuration => ("holdDuration", FieldType::Duration),
            Self::Isolation => ("isolation", FieldType::Text),
            Self::Kind => ("kind", FieldType::Text),
            Self::Message => ("message", FieldType::Text),
            Self::NativeCode => ("nativeCode", FieldType::Text),
            Self::Outcome => ("outcome", FieldType::Text),
            Self::Phase => ("phase", FieldType::Text),
            Self::Policy => ("policy", FieldType::Text),
            Self::Purpose => ("purpose", FieldType::Text),
            Self::Reason => ("reason", FieldType::Text),
            Self::RetryEligible => ("retryEligible", FieldType::Flag),
            Self::RetryPolicy => ("retryPolicy", FieldType::RetryPolicy),
            Self::ReturnedRows => ("returnedRows", FieldType::Count),
            Self::RollbackCode => ("rollbackCode", FieldType::Text),
            Self::Route => ("route", FieldType::Text),
            Self::SharedTimingId => ("sharedTimingId", FieldType::Count),
            Self::Target => ("target", FieldType::Text),
            Self::Trigger => ("trigger", FieldType::Text),
            Self::Type => ("type", FieldType::Text),
        }
    }
}

/// The type of a [`FieldValue`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FieldType {
    Text,
    Count,
    Flag,
    Duration,
    RetryPolicy,
    Cleanup,
}

/// What an event carried in one field.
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
    Cleanup(ConnectionReleaseDisposition, Vec<CleanupCode>),
}

impl fmt::Display for RecordedEvent {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{} {}", self.transition, self.activity_id)?;
        if let Some(parent) = self.parent_activity_id {
            write!(formatter, "<{parent}")?;
        }
        if let Some(outcome) = self.text(EventField::Outcome) {
            write!(formatter, " {outcome}")?;
        }
        match self.count(EventField::CauseActivityId) {
            Some(cause) => write!(formatter, " caused by {cause}"),
            None => Ok(()),
        }
    }
}

type Field = (EventField, FieldValue);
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

    /// The text of `field`, where the event carries it.
    ///
    /// # Panics
    ///
    /// `field` holds another type of value, whether or not the event carries it.
    #[must_use]
    #[track_caller]
    pub fn text(&self, field: EventField) -> Option<&str> {
        self.read(field, FieldType::Text, |value| match value {
            FieldValue::Text(text) => Some(text.as_str()),
            _ => None,
        })
    }

    /// The count of `field`, where the event carries it.
    ///
    /// # Panics
    ///
    /// `field` holds another type of value, whether or not the event carries it.
    #[must_use]
    #[track_caller]
    pub fn count(&self, field: EventField) -> Option<u64> {
        self.read(field, FieldType::Count, |value| match value {
            FieldValue::Count(count) => Some(*count),
            _ => None,
        })
    }

    /// The flag of `field`, where the event carries it.
    ///
    /// # Panics
    ///
    /// `field` holds another type of value, whether or not the event carries it.
    #[must_use]
    #[track_caller]
    pub fn flag(&self, field: EventField) -> Option<bool> {
        self.read(field, FieldType::Flag, |value| match value {
            FieldValue::Flag(flag) => Some(*flag),
            _ => None,
        })
    }

    /// The duration of `field`, where the event carries it.
    ///
    /// # Panics
    ///
    /// `field` holds another type of value, whether or not the event carries it.
    #[must_use]
    #[track_caller]
    pub fn duration(&self, field: EventField) -> Option<Duration> {
        self.read(field, FieldType::Duration, |value| match value {
            FieldValue::Duration(duration) => Some(*duration),
            _ => None,
        })
    }

    /// The Retry Policy an invocation resolved, where the event tells of one.
    #[must_use]
    pub fn retry_policy(&self) -> Option<RetryPolicy> {
        self.read(
            EventField::RetryPolicy,
            FieldType::RetryPolicy,
            |value| match value {
                FieldValue::RetryPolicy(policy) => Some(*policy),
                _ => None,
            },
        )
    }

    /// How the release the event tells of ended, and each condition it met.
    #[must_use]
    pub fn cleanup(&self) -> Option<(ConnectionReleaseDisposition, &[CleanupCode])> {
        self.read(
            EventField::Cleanup,
            FieldType::Cleanup,
            |value| match value {
                FieldValue::Cleanup(disposition, issues) => Some((*disposition, issues.as_slice())),
                _ => None,
            },
        )
    }

    /// What `typed` reads of the value of `field`, which holds an `asked`.
    #[track_caller]
    fn read<'e, T>(
        &'e self,
        field: EventField,
        asked: FieldType,
        typed: impl FnOnce(&'e FieldValue) -> Option<T>,
    ) -> Option<T> {
        let (name, holds) = field.declared();
        assert_eq!(asked, holds, "{name} is read as another type");
        let value = self.fields.get(&field)?;
        let read = typed(value);
        assert!(read.is_some(), "{name} holds {value:?}");
        read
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
            vec![(EventField::Trigger, text(event.trigger().name()))],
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
                (EventField::Target, text(event.target().to_string())),
                (EventField::Kind, text(event.kind().name())),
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
            vec![(EventField::Edition, text(event.edition().to_string()))],
        ),
        ExecutionEvent::TransactionAttemptFinished(event) => {
            ("transactionAttemptFinished", attempted(event.outcome()))
        }
        ExecutionEvent::StreamStarted(event) => (
            "streamStarted",
            with(
                asked(event.target(), event.purpose(), event.edition()),
                [(EventField::BatchSize, FieldValue::Count(event.page_size()))],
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
        ExecutionEvent::StreamPageStarted(_) => ("streamBatchStarted", Vec::new()),
        ExecutionEvent::StreamPageFinished(event) => (
            "streamBatchFinished",
            match event.outcome() {
                StreamPageOutcome::Completed => outcome("completed"),
                StreamPageOutcome::Failed(failure) => activity_failure("failed", failure),
            },
        ),
        ExecutionEvent::ConnectionAcquisitionStarted(event) => {
            let policy = event.policy().map(|policy| text(policy.name()));
            (
                "acquisitionStarted",
                with([], policy.map(|policy| (EventField::Policy, policy))),
            )
        }
        ExecutionEvent::ConnectionAcquisitionFinished(event) => (
            "acquisitionFinished",
            with(
                acquired(event.outcome()),
                [(EventField::Duration, FieldValue::Duration(event.duration()))],
            ),
        ),
        ExecutionEvent::ConnectionReleaseStarted(_) => ("releaseStarted", Vec::new()),
        ExecutionEvent::ConnectionReleaseFinished(event) => (
            "releaseFinished",
            vec![
                cleanup(event.cleanup()),
                (EventField::Duration, FieldValue::Duration(event.duration())),
                (
                    EventField::HoldDuration,
                    FieldValue::Duration(event.hold_duration()),
                ),
            ],
        ),
    }
}

/// What a read or a stream asks for, and the edition of one that is a root.
fn asked(target: &EntityIdentity, purpose: ReadPurpose, edition: Option<&ModelEdition>) -> Fields {
    let fields = [
        (EventField::Target, text(target.to_string())),
        (EventField::Purpose, text(purpose.name())),
    ];
    with(
        fields,
        edition.map(|edition| (EventField::Edition, text(edition.to_string()))),
    )
}

fn invoked(invocation: &TransactionInvocationStarted) -> Fields {
    let preferred = invocation
        .concurrency()
        .map(|preferred| (EventField::Concurrency, text(preferred.name())));
    let fields = [
        (
            EventField::AccessMode,
            text(invocation.access_mode().name()),
        ),
        (EventField::Isolation, text(invocation.isolation().name())),
        (
            EventField::RetryPolicy,
            FieldValue::RetryPolicy(invocation.retry_policy()),
        ),
    ];
    with(fields, preferred)
}

fn answered(call: &DatabaseCallFinished<'_>) -> Fields {
    let answer = match call.outcome() {
        DatabaseCallOutcome::ReadCompleted { returned_rows } => {
            counted("readCompleted", (EventField::ReturnedRows, returned_rows))
        }
        DatabaseCallOutcome::WriteCompleted { affected_rows } => {
            counted("writeCompleted", (EventField::AffectedRows, affected_rows))
        }
        DatabaseCallOutcome::WriteRowsCompleted { returned_rows } => counted(
            "writeRowsCompleted",
            (EventField::ReturnedRows, returned_rows),
        ),
        DatabaseCallOutcome::Failed(failure) => call_failure("failed", failure),
        DatabaseCallOutcome::NotExecuted => outcome("notExecuted"),
        DatabaseCallOutcome::Unconfirmed(failure) => call_failure("unconfirmed", failure),
    };
    let shared = call.shared_timing_id().map(FieldValue::Count);
    with(
        answer,
        [(EventField::Duration, FieldValue::Duration(call.duration()))],
    )
    .into_iter()
    .chain(shared.map(|id| (EventField::SharedTimingId, id)))
    .collect()
}

fn attempted(ended: TransactionAttemptOutcome<'_>) -> Fields {
    match ended {
        TransactionAttemptOutcome::Committed => outcome("committed"),
        TransactionAttemptOutcome::RolledBack(failure) => attempt_failure("rolledBack", failure),
        TransactionAttemptOutcome::RollbackFailed { trigger, rollback } => {
            let code = rollback
                .code()
                .map(|code| (EventField::RollbackCode, text(code)));
            with(attempt_failure("rollbackFailed", trigger), code)
        }
        TransactionAttemptOutcome::BeginFailed(failure) => activity_failure("beginFailed", failure),
    }
}

fn acquired(answer: ConnectionAcquisitionOutcome<'_>) -> Fields {
    match answer {
        ConnectionAcquisitionOutcome::Acquired(route) => {
            with(outcome("acquired"), selection(route))
        }
        ConnectionAcquisitionOutcome::Failed(failure) => failed("failed", failure.diagnostic())
            .into_iter()
            .chain([(EventField::Reason, text(failure.reason().name()))])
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
    vec![(EventField::Outcome, text(name))]
}

fn selection(route: RouteSelection) -> Fields {
    let fallback = route.fallback.map(|reason| text(reason.name()));
    [(EventField::Route, text(route.route.to_string()))]
        .into_iter()
        .chain(fallback.map(|reason| (EventField::Fallback, reason)))
        .collect()
}

fn cleanup(release: &ConnectionReleaseOutcome) -> Field {
    let issues = release.issues().iter().map(CleanupIssue::code).collect();
    (
        EventField::Cleanup,
        FieldValue::Cleanup(release.disposition(), issues),
    )
}

fn counted(name: &str, (rows, count): (EventField, u64)) -> Fields {
    with(outcome(name), [(rows, FieldValue::Count(count))])
}

fn failed(outcome: &str, diagnostic: &FailureDiagnostic) -> Fields {
    [
        (EventField::Outcome, text(outcome)),
        (EventField::Type, text(diagnostic.type_name())),
        (EventField::Message, text(diagnostic.message())),
        (EventField::CauseChain, text(diagnostic.cause_chain())),
    ]
    .into_iter()
    .chain(diagnostic.code().map(|code| (EventField::Code, text(code))))
    .collect()
}

fn call_failure(outcome: &str, failure: DatabaseFailureDiagnostic<'_>) -> Fields {
    let kind = failure.kind().map(DatabaseErrorKind::name);
    let code = failure.native_code();
    failed(outcome, failure.failure())
        .into_iter()
        .chain(kind.map(|kind| (EventField::Category, text(kind))))
        .chain(code.map(|code| (EventField::NativeCode, text(code))))
        .collect()
}

fn activity_failure(outcome: &str, failure: ActivityFailure<'_>) -> Fields {
    let cause = failure.cause_activity_id().map(FieldValue::Count);
    failed(outcome, failure.diagnostic())
        .into_iter()
        .chain(cause.map(|id| (EventField::CauseActivityId, id)))
        .collect()
}

fn attempt_failure(outcome: &str, failure: AttemptFailure<'_>) -> Fields {
    activity_failure(outcome, failure.failure())
        .into_iter()
        .chain([
            (EventField::Phase, text(failure.phase().name())),
            (
                EventField::RetryEligible,
                FieldValue::Flag(failure.retry_eligible()),
            ),
        ])
        .collect()
}
