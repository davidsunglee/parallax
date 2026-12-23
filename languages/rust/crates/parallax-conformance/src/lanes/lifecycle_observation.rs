//! What the modeled lanes observe of a run, read from the events a recording
//! provider installed on each of its Databases receives: the Database Calls,
//! what each served and which transaction attempt made it, and the run's
//! `executionLifecycle` as `m-case-format` projects it.

use std::collections::{BTreeMap, HashMap};
use std::iter::successors;
use std::time::Duration;

use parallax::{ExecutionId, LifecycleProvider};
use parallax_core::Statement;
use parallax_lifecycle_recorder::{LifecycleRecorder, RecordedEvent};
use parallax_yaml_json::{Float, JsonValue, parse_json};

use super::{Emission, count, object};
use crate::corpus::Unassembled;
use crate::envelope;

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
            .filter_map(|event| {
                let rows = event.field("affectedRows")?.parse().ok()?;
                Some((activity(event), rows))
            })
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
    /// index in `emissions`, the envelope's.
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

/// The number or boolean `text` spells.
fn literal(text: &str) -> Result<JsonValue, Unassembled> {
    parse_json(text).map_err(|error| format!("an event holds {text:?}: {error}"))
}

/// `event` as a case authors it, a call's start naming the statement at index
/// `statement` where the envelope emits it.
fn portable(event: &RecordedEvent, statement: Option<usize>) -> Result<JsonValue, Unassembled> {
    let id = |id: u64| literal(&id.to_string());
    let statement = statement
        .filter(|_| calls(event))
        .map(|index| ("statement", count(index)));
    let payload = payload(event.transition, &event.fields)?;
    Ok(object([
        ("sequence", id(event.sequence)?),
        ("activity", id(event.activity_id)?),
        (
            "parent",
            event.parent_activity_id.map_or(Ok(JsonValue::Null), id)?,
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
    fields: &BTreeMap<&'static str, String>,
) -> Result<Payload, Unassembled> {
    let mut payload = Vec::new();
    for (&name, text) in fields {
        match name {
            "accessMode" | "category" | "concurrency" | "edition" | "fallback" | "isolation"
            | "kind" | "outcome" | "phase" | "policy" | "purpose" | "reason" | "route"
            | "target" | "trigger" => payload.push((name, string(text))),
            "affectedRows" | "batchSize" | "retryEligible" | "returnedRows" => {
                payload.push((name, literal(text)?));
            }
            "causeActivityId" => payload.push(("cause", literal(text)?)),
            "cleanup" => payload.extend(cleanup(text)?),
            "code" | "rollbackCode" => {
                if envelope::names_a_raised_error(text)? {
                    payload.push((name, string(text)));
                }
            }
            "maxRetries" => {
                payload.extend([("invocation", string("outer")), ("retry", retry(fields)?)]);
            }
            // The diagnostic every failure carries.
            "type" => payload.extend(match (transition, fields.contains_key("category")) {
                ("databaseCallFinished", true) => None,
                ("databaseCallFinished", false) => Some(("category", JsonValue::Null)),
                _ if fields.contains_key("causeActivityId") => {
                    Some(("attribution", string("caused")))
                }
                _ => Some(("attribution", string("direct"))),
            }),
            // Read by `retry`, or never portable.
            "baseDelayNs"
            | "maxDelayNs"
            | "retryDeadlocks"
            | "retryExclusionConflicts"
            | "retryOptimisticConflicts"
            | "retryTemporalConflicts"
            | "causeChain"
            | "durationNs"
            | "holdDurationNs"
            | "message"
            | "nativeCode"
            | "sharedTimingId" => {}
            _ => return Err(format!("{transition} holds {name}, which no oracle states")),
        }
    }
    Ok(payload)
}

/// The disposition a cleanup established, and each issue it met.
fn cleanup(text: &str) -> Result<Payload, Unassembled> {
    let mut words = text.split(' ');
    let disposition = words.next().map(|word| ("cleanup", string(word)));
    let issues: Vec<JsonValue> = words
        .map(|issue| {
            issue
                .split_once('/')
                .map(|(phase, code)| object([("phase", string(phase)), ("code", string(code))]))
                .ok_or_else(|| format!("a cleanup met {issue:?}, which is no issue"))
        })
        .collect::<Result<_, _>>()?;
    let issues = (!issues.is_empty()).then_some(("issues", JsonValue::Sequence(issues)));
    Ok(disposition.into_iter().chain(issues).collect())
}

/// The Retry Policy an invocation resolved.
fn retry(fields: &BTreeMap<&'static str, String>) -> Result<JsonValue, Unassembled> {
    let stated = |name: &str| {
        let text = fields.get(name);
        text.ok_or_else(|| format!("an invocation states no {name}"))
    };
    let seconds = |name: &str| {
        let nanos = stated(name)?.parse().map_err(|_| format!("no {name}"))?;
        let seconds = Duration::from_nanos(nanos).as_secs_f64();
        Ok::<_, Unassembled>(JsonValue::Float(Float::from(seconds)))
    };
    let settings = [
        "maxRetries",
        "retryDeadlocks",
        "retryExclusionConflicts",
        "retryOptimisticConflicts",
        "retryTemporalConflicts",
    ]
    .into_iter()
    .map(|name| Ok((name, literal(stated(name)?)?)))
    .collect::<Result<Vec<_>, Unassembled>>()?;
    let backoff = object([
        ("baseDelay", seconds("baseDelayNs")?),
        ("maxDelay", seconds("maxDelayNs")?),
    ]);
    Ok(object(settings.into_iter().chain([("backoff", backoff)])))
}

#[cfg(test)]
mod tests;
