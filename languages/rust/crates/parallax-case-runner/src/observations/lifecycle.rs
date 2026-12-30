//! What the walkers observe of a run, read from the events a recording
//! provider installed on each of its Databases receives: the Database Calls,
//! what each served and which transaction attempt made it, and the run's
//! `executionLifecycle` as `m-case-format` projects it.

use std::collections::HashMap;
use std::iter::successors;
use std::time::Duration;

use parallax::{ExecutionId, LifecycleProvider};
use parallax_core::{CleanupCode, ConnectionReleaseDisposition, RetryPolicy, Statement};
use parallax_lifecycle_recorder::{EventField, LifecycleRecorder, RecordedEvent};
use parallax_yaml_json::{Float, JsonValue};

use crate::case::Case;
use crate::case_schema;
use crate::corpus::Unassembled;
use crate::json::{self, count, object, string};
use crate::observations::Emission;

/// One activity of a run: its root, and its ID there.
pub(crate) type Activity = (ExecutionId, u64);

fn activity(event: &RecordedEvent) -> Activity {
    (event.execution_id, event.activity_id)
}

/// One Database Call of a run.
#[derive(Debug, Clone)]
pub(crate) struct Call {
    pub(crate) activity: Activity,
    /// The transaction attempt that made the call, where one did.
    pub(crate) attempt: Option<Activity>,
    pub(crate) statement: Statement,
    pub(crate) purpose: Purpose,
    /// How many rows a write the database answered affected.
    pub(crate) affected: Option<u64>,
}

/// What a Database Call served.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Purpose {
    /// A read that publishes what it finds.
    Read,
    /// A read a write owes: the acquisition of its target, or a Flush's read
    /// of coverage.
    Owed,
    /// A write of a Flush.
    Write,
    /// A key reservation.
    Reservation,
}

impl Purpose {
    /// What `call` served, by its own kind and the activity `parent` it ran
    /// under.
    fn of(call: &RecordedEvent, parent: &RecordedEvent) -> Self {
        match (
            parent.text(EventField::Purpose),
            call.text(EventField::Kind),
        ) {
            (Some("reservation"), _) => Self::Reservation,
            (_, Some("write")) => Self::Write,
            (Some("row-acquisition"), _) => Self::Owed,
            _ if parent.transition == "flushStarted" => Self::Owed,
            _ => Self::Read,
        }
    }
}

/// The Database Calls and roots of a run, whichever of its Databases ran them,
/// in the order delivered.
#[derive(Debug, Clone, Default)]
pub(crate) struct Ledger(LifecycleRecorder);

impl Ledger {
    /// What observes a Database into this ledger.
    pub(crate) fn provider(&self) -> impl LifecycleProvider {
        self.0.clone()
    }

    /// How many calls the ledger holds, a failed one included.
    pub(crate) fn mark(&self) -> usize {
        self.0.events().iter().filter(|event| calls(event)).count()
    }

    /// The calls made since `mark`.
    pub(crate) fn since(&self, mark: usize) -> Vec<Call> {
        let events = self.0.events();
        let started: HashMap<Activity, &RecordedEvent> = events
            .iter()
            .filter(|event| event.transition.ends_with("Started"))
            .map(|event| (activity(event), event))
            .collect();
        let affected: HashMap<Activity, u64> = events
            .iter()
            .filter_map(|event| Some((activity(event), event.count(EventField::AffectedRows)?)))
            .collect();
        let parent = |event: &RecordedEvent| {
            let parent = event.parent_activity_id?;
            started.get(&(event.execution_id, parent)).copied()
        };
        events
            .iter()
            .filter(|event| calls(event))
            .skip(mark)
            .map(|event| {
                let (Some(statement), Some(owner)) = (event.statement.clone(), parent(event))
                else {
                    unreachable!("a Database Call presents a statement under another activity");
                };
                Call {
                    activity: activity(event),
                    attempt: successors(Some(owner), |event| parent(event))
                        .find(|event| attempts(event))
                        .map(activity),
                    statement,
                    purpose: Purpose::of(event, owner),
                    affected: affected.get(&activity(event)).copied(),
                }
            })
            .collect()
    }

    /// Each transaction attempt so far, in the order they started.
    pub(crate) fn attempts(&self) -> Vec<Activity> {
        let events = self.0.events();
        let started = events.iter().filter(|event| attempts(event));
        started.map(activity).collect()
    }

    /// How `attempt` ended, in core's spelling, where it has.
    pub(crate) fn outcome(&self, attempt: Activity) -> Option<String> {
        let events = self.0.events();
        let mut finished = events
            .iter()
            .filter(|event| event.transition == "transactionAttemptFinished");
        let finished = finished.find(|event| activity(event) == attempt)?;
        finished.text(EventField::Outcome).map(str::to_owned)
    }

    /// The `executionLifecycle` of a run of `case`, each call naming its
    /// statement by its index in `emissions`. On the API lane no call names
    /// one (`m-case-format` *The execution lifecycle oracle*).
    ///
    /// # Errors
    ///
    /// Emissions the calls index are not, one for one and in delivery order,
    /// statements of the run's calls, or the case schema does not read as
    /// JSON.
    pub(crate) fn observation(
        &self,
        case: &Case,
        emissions: &[Emission],
    ) -> Result<JsonValue, Unassembled> {
        let emissions = if case.on_api_lane() { &[] } else { emissions };
        let events = self.0.events();
        let statements: HashMap<Activity, usize> = emissions
            .iter()
            .enumerate()
            .filter_map(|(index, emission)| emission.call.map(|call| (call, index)))
            .collect();
        let named = |event: &RecordedEvent| statements.get(&activity(event)).copied();
        let delivered = events.iter().filter(|event| calls(event));
        if !delivered.filter_map(named).eq(0..emissions.len()) {
            return Err("the emissions are not the run's calls in delivery order".to_owned());
        }
        let roots = self.0.roots();
        let roots = roots
            .iter()
            .enumerate()
            .map(|(index, root)| {
                let own = events
                    .iter()
                    .filter(|event| event.execution_id == root.id())
                    .map(|event| portable(event, named(event)))
                    .collect::<Result<_, _>>()?;
                Ok(object([
                    ("execution", count(index + 1)),
                    ("kind", string(root.kind().name())),
                    ("events", JsonValue::Sequence(own)),
                ]))
            })
            .collect::<Result<_, Unassembled>>()?;
        Ok(object([("roots", JsonValue::Sequence(roots))]))
    }
}

fn calls(event: &RecordedEvent) -> bool {
    event.transition == "databaseCallStarted"
}

fn attempts(event: &RecordedEvent) -> bool {
    event.transition == "transactionAttemptStarted"
}

/// `event` as a case authors it, a call's start naming the statement at index
/// `statement` where the envelope emits it.
fn portable(event: &RecordedEvent, statement: Option<usize>) -> Result<JsonValue, Unassembled> {
    let statement = statement
        .filter(|_| calls(event))
        .map(|index| ("statement", count(index)));
    let payload = payload(event)?;
    Ok(object([
        ("sequence", count(event.sequence)),
        ("activity", count(event.activity_id)),
        (
            "parent",
            event.parent_activity_id.map_or(JsonValue::Null, count),
        ),
        (
            event.transition,
            object(payload.into_iter().chain(statement)),
        ),
    ]))
}

type Payload = Vec<(&'static str, JsonValue)>;

/// The portable half of what `event` carries.
fn payload(event: &RecordedEvent) -> Result<Payload, Unassembled> {
    event
        .fields
        .keys()
        .try_fold(Payload::new(), |mut payload, field| {
            payload.extend(portable_field(event, *field)?);
            Ok(payload)
        })
}

/// What a case states of `field`, which `event` carries: nothing where it is
/// not portable.
fn portable_field(event: &RecordedEvent, field: EventField) -> Result<Payload, Unassembled> {
    let name = field.name();
    let one = |value: Option<JsonValue>| value.map(|value| (name, value)).into_iter().collect();
    Ok(match field {
        EventField::AccessMode
        | EventField::Category
        | EventField::Concurrency
        | EventField::Edition
        | EventField::Fallback
        | EventField::Isolation
        | EventField::Kind
        | EventField::Outcome
        | EventField::Phase
        | EventField::Policy
        | EventField::Purpose
        | EventField::Reason
        | EventField::Route
        | EventField::Target
        | EventField::Trigger => one(event.text(field).map(string)),
        EventField::AffectedRows | EventField::BatchSize | EventField::ReturnedRows => {
            one(event.count(field).map(count))
        }
        EventField::RetryEligible => one(event.flag(field).map(JsonValue::Bool)),
        EventField::CauseActivityId => {
            let cause = event.count(field).map(|id| ("cause", count(id)));
            cause.into_iter().collect()
        }
        EventField::Cleanup => event
            .cleanup()
            .map_or_else(Vec::new, |(disposition, issues)| {
                cleanup(disposition, issues)
            }),
        EventField::Code | EventField::RollbackCode => match event.text(field) {
            Some(code) if case_schema::names_a_raised_error(code)? => one(Some(string(code))),
            _ => Vec::new(),
        },
        EventField::RetryPolicy => event.retry_policy().map_or_else(Vec::new, |policy| {
            vec![("invocation", string("outer")), ("retry", retry(&policy))]
        }),
        EventField::Type => attribution(event).into_iter().collect(),
        EventField::CauseChain
        | EventField::Duration
        | EventField::HoldDuration
        | EventField::Message
        | EventField::NativeCode
        | EventField::SharedTimingId => Vec::new(),
    })
}

/// What a case states of the failure `event` tells of even where the event
/// carries nothing: a Database Call's missing category, and whether any other
/// activity's failure came from a child of its own.
fn attribution(event: &RecordedEvent) -> Option<(&'static str, JsonValue)> {
    let carries = |field| event.fields.contains_key(&field);
    if event.transition == "databaseCallFinished" {
        return (!carries(EventField::Category)).then_some(("category", JsonValue::Null));
    }
    let caused = carries(EventField::CauseActivityId);
    Some((
        "attribution",
        string(if caused { "caused" } else { "direct" }),
    ))
}

/// The disposition a cleanup established, and each issue it met.
fn cleanup(disposition: ConnectionReleaseDisposition, issues: &[CleanupCode]) -> Payload {
    let issue = |code: &CleanupCode| {
        object([
            ("phase", string(code.phase().name())),
            ("code", string(code.name())),
        ])
    };
    let issues = (!issues.is_empty()).then(|| {
        let issues = issues.iter().map(issue).collect();
        ("issues", JsonValue::Sequence(issues))
    });
    [("cleanup", string(disposition.name()))]
        .into_iter()
        .chain(issues)
        .collect()
}

/// The Retry Policy an invocation resolved.
fn retry(policy: &RetryPolicy) -> JsonValue {
    let seconds = |delay: Duration| JsonValue::Float(Float::from(json::seconds(delay)));
    let backoff = policy.backoff();
    object([
        ("maxRetries", count(policy.max_retries())),
        ("retryDeadlocks", JsonValue::Bool(policy.retry_deadlocks())),
        (
            "retryExclusionConflicts",
            JsonValue::Bool(policy.retry_exclusion_conflicts()),
        ),
        (
            "retryOptimisticConflicts",
            JsonValue::Bool(policy.retry_optimistic_conflicts()),
        ),
        (
            "retryTemporalConflicts",
            JsonValue::Bool(policy.retry_temporal_conflicts()),
        ),
        (
            "backoff",
            object([
                ("baseDelay", seconds(backoff.base_delay())),
                ("maxDelay", seconds(backoff.max_delay())),
            ]),
        ),
    ])
}

#[cfg(test)]
mod tests;
