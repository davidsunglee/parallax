//! A lifecycle provider that keeps what it is told, for tests that compare
//! exact events.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use parallax_core::{
    AcquisitionOutcome, ActivityFailure, BoxError, Category, DatabaseCallOutcome, ExecutionEvent,
    ExecutionId, FailureDiagnostic, HandlerError, LifecycleHandler, LifecycleProvider, ReadOutcome,
    ReleaseOutcome, ResourceReport, RootExecution, RouteSelection, Statement,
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
/// in its root, and what else it carried as text by name.
///
/// It displays as `acquisitionStarted 2<1`: its transition, its activity and
/// that one's parent, then its outcome where it has one, and the activity
/// that caused it to fail where one did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedEvent {
    pub transition: &'static str,
    pub execution_id: ExecutionId,
    pub sequence: u64,
    pub activity_id: u64,
    pub parent_activity_id: Option<u64>,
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

/// The transition of `event`, and what it carries beyond where it stands.
fn described(event: &ExecutionEvent<'_>) -> (&'static str, Fields) {
    match event {
        ExecutionEvent::ReadStarted(event) => (
            "readStarted",
            [
                ("target", event.target().to_string()),
                ("purpose", event.purpose().name().to_owned()),
            ]
            .into_iter()
            .chain(
                event
                    .edition()
                    .map(|edition| ("edition", edition.to_string())),
            )
            .collect(),
        ),
        ExecutionEvent::ReadFinished(event) => (
            "readFinished",
            match event.outcome() {
                ReadOutcome::Completed => outcome("completed"),
                ReadOutcome::Failed(failure) => activity_failure(failure),
            },
        ),
        ExecutionEvent::DatabaseCallStarted(event) => (
            "databaseCallStarted",
            [
                ("target", event.target().to_string()),
                ("kind", event.kind().name().to_owned()),
            ]
            .into_iter()
            .chain(statement(event.statement()))
            .collect(),
        ),
        ExecutionEvent::DatabaseCallFinished(event) => {
            let answer = match event.outcome() {
                DatabaseCallOutcome::ReadCompleted { returned_rows } => [
                    outcome("readCompleted"),
                    vec![("returnedRows", returned_rows.to_string())],
                ]
                .concat(),
                DatabaseCallOutcome::Failed(failure) => {
                    let category = failure.category().map(Category::name);
                    let code = failure.native_code();
                    failed(failure.failure())
                        .into_iter()
                        .chain(category.map(|category| ("category", category.to_owned())))
                        .chain(code.map(|code| ("nativeCode", code.to_owned())))
                        .collect()
                }
            };
            let shared = event.shared_timing_id().map(|id| id.to_string());
            let timing = [("durationNs", event.duration().as_nanos().to_string())];
            (
                "databaseCallFinished",
                answer
                    .into_iter()
                    .chain(statement(event.statement()))
                    .chain(timing)
                    .chain(shared.map(|id| ("sharedTimingId", id)))
                    .collect(),
            )
        }
        ExecutionEvent::AcquisitionStarted(event) => (
            "acquisitionStarted",
            event
                .policy()
                .map(|policy| ("policy", format!("{policy:?}")))
                .into_iter()
                .collect(),
        ),
        ExecutionEvent::AcquisitionFinished(event) => {
            let answer: Fields = match event.outcome() {
                AcquisitionOutcome::Acquired(route) => {
                    [outcome("acquired"), selection(route)].concat()
                }
                AcquisitionOutcome::Failed(failure) => failed(failure.diagnostic())
                    .into_iter()
                    .chain([("reason", format!("{:?}", failure.reason()))])
                    .chain(failure.selection().into_iter().flat_map(selection))
                    .chain(failure.cleanup().map(cleanup))
                    .collect(),
            };
            let timing = [("durationNs", event.duration().as_nanos().to_string())];
            (
                "acquisitionFinished",
                answer.into_iter().chain(timing).collect(),
            )
        }
        ExecutionEvent::ReleaseStarted(_) => ("releaseStarted", Vec::new()),
        ExecutionEvent::ReleaseFinished(event) => (
            "releaseFinished",
            vec![
                cleanup(event.cleanup()),
                ("durationNs", event.duration().as_nanos().to_string()),
                (
                    "holdDurationNs",
                    event.hold_duration().as_nanos().to_string(),
                ),
            ],
        ),
    }
}

fn outcome(name: &str) -> Fields {
    vec![("outcome", name.to_owned())]
}

fn statement(statement: &Statement) -> [(&'static str, String); 2] {
    [
        ("sql", statement.sql().to_string()),
        ("binds", format!("{:?}", statement.binds())),
    ]
}

fn selection(route: RouteSelection) -> Fields {
    let fallback = route.fallback.map(|reason| format!("{reason:?}"));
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
    let text = std::iter::once(format!("{:?}", release.disposition()))
        .chain(conditions)
        .collect();
    ("cleanup", text)
}

fn failed(diagnostic: &FailureDiagnostic) -> Fields {
    [
        ("outcome", "failed".to_owned()),
        ("type", diagnostic.type_name().to_owned()),
        ("message", diagnostic.message().to_owned()),
        ("causeChain", diagnostic.cause_chain().to_owned()),
    ]
    .into_iter()
    .chain(diagnostic.code().map(|code| ("code", code.to_owned())))
    .collect()
}

fn activity_failure(failure: ActivityFailure<'_>) -> Fields {
    let cause = failure.cause_activity_id().map(|id| id.to_string());
    failed(failure.diagnostic())
        .into_iter()
        .chain(cause.map(|id| ("causeActivityId", id)))
        .collect()
}
