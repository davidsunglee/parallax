//! What the modeled lanes observe of a run, read from the events a recording
//! provider installed on each of its Databases receives: the Database Calls,
//! what each served and which transaction attempt made it, and the run's
//! `executionLifecycle` as `m-case-format` projects it.

use std::collections::{BTreeMap, HashMap};
use std::iter::successors;
use std::time::Duration;

use parallax::{ExecutionId, LifecycleProvider};
use parallax_core::{CleanupCode, ReleaseDisposition, RetryPolicy, Statement};
use parallax_lifecycle_recorder::{FieldValue, LifecycleRecorder, RecordedEvent};
use parallax_yaml_json::{Float, JsonValue};

use super::{Emission, count, object};
use crate::case_schema;
use crate::corpus::Unassembled;

/// One activity of a run: its root, and its ID there.
pub(crate) type Activity = (ExecutionId, u64);

fn activity(event: &RecordedEvent) -> Activity {
    (event.execution_id, event.activity_id)
}

/// One Database Call of a run.
#[derive(Debug, Clone)]
pub(crate) struct Call {
    pub(super) activity: Activity,
    /// The transaction attempt that made the call, where one did.
    pub(super) attempt: Option<Activity>,
    pub(super) statement: Statement,
    pub(super) purpose: Purpose,
    /// How many rows a write the database answered affected.
    pub(super) affected: Option<u64>,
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
        match (parent.field("purpose"), call.field("kind")) {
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
    pub(super) fn provider(&self) -> impl LifecycleProvider {
        self.0.clone()
    }

    /// How many calls the ledger holds, a failed one included.
    pub(super) fn mark(&self) -> usize {
        self.0.events().iter().filter(|event| calls(event)).count()
    }

    /// The calls made since `mark`.
    pub(super) fn since(&self, mark: usize) -> Vec<Call> {
        let events = self.0.events();
        let started: HashMap<Activity, &RecordedEvent> = events
            .iter()
            .filter(|event| event.transition.ends_with("Started"))
            .map(|event| (activity(event), event))
            .collect();
        let affected: HashMap<Activity, u64> = events
            .iter()
            .filter_map(|event| Some((activity(event), event.count("affectedRows")?)))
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
    pub(super) fn attempts(&self) -> Vec<Activity> {
        let events = self.0.events();
        let started = events.iter().filter(|event| attempts(event));
        started.map(activity).collect()
    }

    /// The run's `executionLifecycle`, each call naming its statement by its
    /// index in `emissions`.
    ///
    /// # Errors
    ///
    /// The emissions are not, one for one and in delivery order, statements of
    /// the run's calls, or an event holds what the projection does not know.
    pub(super) fn observation(&self, emissions: &[Emission]) -> Result<JsonValue, Unassembled> {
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

fn string(text: &str) -> JsonValue {
    JsonValue::String(text.to_owned())
}

/// `event` as a case authors it, a call's start naming the statement at index
/// `statement` where the envelope emits it.
fn portable(event: &RecordedEvent, statement: Option<usize>) -> Result<JsonValue, Unassembled> {
    let statement = statement
        .filter(|_| calls(event))
        .map(|index| ("statement", count(index)));
    let payload = payload(event.transition, &event.fields)?;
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

/// The portable half of what a `transition` carries as `fields`.
fn payload(
    transition: &str,
    fields: &BTreeMap<&'static str, FieldValue>,
) -> Result<Payload, Unassembled> {
    let mut payload = Vec::new();
    for (&name, value) in fields {
        match (name, value) {
            (
                "accessMode" | "category" | "concurrency" | "edition" | "fallback" | "isolation"
                | "kind" | "outcome" | "phase" | "policy" | "purpose" | "reason" | "route"
                | "target" | "trigger",
                FieldValue::Text(text),
            ) => payload.push((name, string(text))),
            ("affectedRows" | "batchSize" | "returnedRows", FieldValue::Count(rows)) => {
                payload.push((name, count(*rows)));
            }
            ("retryEligible", FieldValue::Flag(eligible)) => {
                payload.push((name, JsonValue::Bool(*eligible)));
            }
            ("causeActivityId", FieldValue::Count(id)) => payload.push(("cause", count(*id))),
            ("cleanup", FieldValue::Cleanup(disposition, issues)) => {
                payload.extend(cleanup(*disposition, issues));
            }
            ("code" | "rollbackCode", FieldValue::Text(code)) => {
                if case_schema::names_a_raised_error(code)? {
                    payload.push((name, string(code)));
                }
            }
            ("retryPolicy", FieldValue::RetryPolicy(policy)) => {
                payload.extend([("invocation", string("outer")), ("retry", retry(policy))]);
            }
            // The diagnostic every failure carries.
            ("type", _) => payload.extend(match (transition, fields.contains_key("category")) {
                ("databaseCallFinished", true) => None,
                ("databaseCallFinished", false) => Some(("category", JsonValue::Null)),
                _ if fields.contains_key("causeActivityId") => {
                    Some(("attribution", string("caused")))
                }
                _ => Some(("attribution", string("direct"))),
            }),
            // Never portable.
            (
                "causeChain" | "duration" | "holdDuration" | "message" | "nativeCode"
                | "sharedTimingId",
                _,
            ) => {}
            _ => {
                return Err(format!(
                    "{transition} holds {name} as {value:?}, which no oracle states"
                ));
            }
        }
    }
    Ok(payload)
}

/// The disposition a cleanup established, and each issue it met.
fn cleanup(disposition: ReleaseDisposition, issues: &[CleanupCode]) -> Payload {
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
    let seconds = |delay: Duration| JsonValue::Float(Float::from(delay.as_secs_f64()));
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
#[path = "lifecycle_observation/tests.rs"]
mod tests;
