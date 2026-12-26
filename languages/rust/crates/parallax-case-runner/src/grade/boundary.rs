//! What a boundary's attempts answered, called and left stored, held to the
//! actions its case states. The amounts and keys follow from the row and the key
//! sequence those actions address, and the attempts from the case's fault,
//! outcome and Retry Policy. No case states any of these.

use parallax::{AttributeMetadata, DomainModel, KeySequence, TemporalDimension};
use parallax_yaml_json::{Integer, JsonValue};

use super::Grading;
use super::values::{canonical, same_rows, same_table_state};
use crate::case::Case;
use crate::corpus::Unassembled;
use crate::json::{count, index, member, object, on_postgres, sequence, string, text};
use crate::perform::boundary::{Outcome, Target, sequenced};
use crate::perform::write_sequence::key;
use crate::set_up::fault::Fault;
use crate::set_up::options::Options;

/// What a boundary may state of its run.
const GRADED: [&str; 4] = [
    "outcome",
    "databaseCalls",
    "executionLifecycle",
    "tableState",
];

pub(super) fn grade(case: &Case, grading: &mut Grading<'_>) {
    let Some(model) = grading.model(case) else {
        return;
    };
    if let Err(ungraded) = hold(case, model, grading) {
        grading.found.push(format!("boundary: {ungraded}"));
    }
}

fn hold(case: &Case, model: &DomainModel, grading: &mut Grading<'_>) -> Result<(), Unassembled> {
    let steps = sequence(case.when().get("boundary"));
    let actions: Vec<_> = steps
        .iter()
        .map(|step| text(member(step, "action")))
        .collect();
    let then = case.then();
    let ungraded = then.iter().filter(|(name, _)| !GRADED.contains(name));
    let ungraded = ungraded.map(|(name, _)| format!("{name}: no boundary is graded by it"));
    grading.found.extend(ungraded);

    let outcome = Outcome::of(case)?;
    grading.equal("outcome", Some(&string(outcome.name())));
    let stated = calls(case)?;
    grading.counts("databaseCalls", &count(stated));
    let runs = runs(case, &actions, outcome, stated)?;
    let attempts = attempts(model, &runs, stated)?;
    grading.equal("attempts", Some(&attempts));
    grading.counts("runs", &count(runs.len()));
    grading.equal("reads", Some(&answered(case, &runs)?));
    grading.equal("keys", Some(&allocated(model, &runs)?));
    grading.equal("sessionDefault", case.given().get("sessionDefault"));
    if let Some(stated) = then.get("executionLifecycle") {
        grading.equal("executionLifecycle", Some(stated));
    }

    let stored = then.get("tableState");
    if let Some(stated) = stored {
        grading.compare("tableState", |observed| same_table_state(observed, stated));
    }
    if actions.contains(&"insert") {
        // Its rows are graded by the tables the case states.
        if stored.is_none() {
            let unstated = "stored: the case states no tables for what it inserts";
            grading.found.push(unstated.to_owned());
        }
        return Ok(());
    }
    let amendments = match outcome {
        Outcome::Committed => amendments(&actions),
        Outcome::Aborted | Outcome::Faulted(_) => 0,
    };
    let (removed, added) = (grading.observed("removed"), grading.observed("added"));
    let left = match (removed, added) {
        (Some(JsonValue::Sequence(removed)), Some(added @ JsonValue::Sequence(rows))) => {
            if amendments == 0 {
                removed.is_empty() && rows.is_empty()
            } else {
                amends(model, Target::of(case)?, amendments, (removed, added))?
            }
        }
        _ => false,
    };
    if !left {
        grading.found.push(format!(
            "stored: the boundary {} and removed {removed:?} and added {added:?}",
            outcome.name()
        ));
    }
    Ok(())
}

/// The Database Calls `case` costs on Postgres, one where it states no count.
/// Its schema reads `2.0` as the integer it is.
fn calls(case: &Case) -> Result<usize, Unassembled> {
    let Some(stated) = case.then().get("databaseCalls") else {
        return Ok(1);
    };
    index(on_postgres(stated).map(canonical).as_ref())
        .ok_or_else(|| format!("databaseCalls states no count on postgres: {stated:?}"))
}

fn amendments(actions: &[&str]) -> i64 {
    let amendments = actions.iter().map(|action| i64::from(*action == "amend"));
    amendments.sum()
}

/// One run of a boundary's body, in an attempt of its own.
struct Run<'a> {
    /// The actions it performed.
    actions: &'a [&'a str],
    /// How its attempt ended.
    ended: &'static str,
    /// Whether the fault met its first write, which ended it.
    struck: bool,
}

/// Each time the body of `case`, which states `actions`, runs on the way to
/// `outcome`, in `stated` calls. A fault of the work strikes the first run of a
/// boundary that commits. Otherwise it strikes the first and every replay the
/// policy admits. A boundary that never opened runs none.
fn runs<'a>(
    case: &Case,
    actions: &'a [&'a str],
    outcome: Outcome,
    stated: usize,
) -> Result<Vec<Run<'a>>, Unassembled> {
    let fault = Fault::of(case)?.filter(|fault| fault.meets_work());
    let flushed = fault.and_then(|_| first_flush(actions, outcome));
    let struck = match (fault, outcome) {
        (Some(_), Outcome::Committed) => usize::from(flushed.is_some()),
        (Some(fault), Outcome::Faulted(_)) => {
            let policy = Options::of(case)?.resolved().retry_policy();
            usize::try_from(fault.retries(policy)).map_or(usize::MAX, |retries| retries + 1)
        }
        _ => 0,
    };
    if struck > stated {
        return Err(too_few(stated));
    }
    let last = match outcome {
        Outcome::Committed => Some("committed"),
        Outcome::Aborted => Some("rolledBack"),
        Outcome::Faulted(_) => None,
    };
    let performed = &actions[..flushed.unwrap_or(actions.len())];
    let struck = std::iter::repeat_n((performed, "rolledBack", true), struck);
    let runs = struck.chain(last.map(|ended| (actions, ended, false)));
    Ok(runs
        .map(|(actions, ended, struck)| Run {
            actions,
            ended,
            struck,
        })
        .collect())
}

/// How many of `actions` a run performs ahead of the flush that presents its
/// first write: those before the read that sees the write, or all of them where
/// the commit does. None where the body ends with the write still buffered.
fn first_flush(actions: &[&str], outcome: Outcome) -> Option<usize> {
    let write = actions
        .iter()
        .position(|action| matches!(*action, "amend" | "insert"))?;
    let read = actions[write..].iter().position(|action| *action == "read");
    read.map(|read| write + read)
        .or((outcome != Outcome::Aborted).then_some(actions.len()))
}

/// How each attempt of `runs` ended, and its share of the `stated` calls. One
/// the fault struck presented its reads, its reservations and the write struck.
/// The attempt after them made what is left. A boundary that never opened made
/// one attempt.
fn attempts(
    model: &DomainModel,
    runs: &[Run<'_>],
    stated: usize,
) -> Result<JsonValue, Unassembled> {
    let attempt =
        |ended, calls: usize| object([("outcome", string(ended)), ("databaseCalls", count(calls))]);
    if runs.is_empty() {
        return Ok(JsonValue::Sequence(vec![attempt("beginFailed", 0)]));
    }
    let struck = runs.iter().filter(|run| run.struck).enumerate();
    let struck = struck.map(|(earlier, run)| {
        let performed = |action| run.actions.iter().filter(move |stated| **stated == action);
        let allocations = performed("allocate").count();
        let reserved = reservations(model, earlier * allocations, allocations)?;
        Ok(performed("read").count() + reserved + 1)
    });
    let struck = struck.collect::<Result<Vec<_>, Unassembled>>()?;
    let left = stated.checked_sub(struck.iter().sum());
    let left = left.ok_or_else(|| too_few(stated))?;
    let calls = struck.into_iter().chain([left]);
    let attempts = runs.iter().zip(calls);
    let attempts = attempts.map(|(run, calls)| attempt(run.ended, calls));
    Ok(JsonValue::Sequence(attempts.collect()))
}

fn too_few(stated: usize) -> Unassembled {
    format!("databaseCalls states {stated}, fewer than its struck attempts make")
}

/// How many blocks `allocations` reserve after `earlier` ones, each block's
/// first key reserving it.
fn reservations(
    model: &DomainModel,
    earlier: usize,
    allocations: usize,
) -> Result<usize, Unassembled> {
    if allocations == 0 {
        return Ok(0);
    }
    let block = usize::try_from(sequence_of(model)?.batch_size()).unwrap_or(1);
    let allocated = earlier..earlier + allocations;
    Ok(allocated.filter(|key| key % block == 0).count())
}

fn sequence_of(model: &DomainModel) -> Result<&KeySequence, Unassembled> {
    let declared = key(sequenced(model)?)?.key_sequence();
    declared.ok_or_else(|| "the key has no sequence".to_owned())
}

/// The amount each read of `runs` answers, those its own run amended before it
/// included.
fn answered(case: &Case, runs: &[Run<'_>]) -> Result<JsonValue, Unassembled> {
    let reads = runs.iter().flat_map(|run| {
        let actions = run.actions.iter().enumerate();
        let reads = actions.filter(|(_, action)| **action == "read");
        reads.map(|(step, _)| amendments(&run.actions[..step]))
    });
    let amounts = reads.map(|amendments| Ok(Target::of(case)?.after(amendments.into())));
    amounts.collect::<Result<_, _>>().map(JsonValue::Sequence)
}

/// The keys `runs` allocate, the first ones of a sequence nothing else uses. A
/// run that was rolled back gives none back.
fn allocated(model: &DomainModel, runs: &[Run<'_>]) -> Result<JsonValue, Unassembled> {
    let actions = runs.iter().flat_map(|run| run.actions);
    let allocations = actions.filter(|action| **action == "allocate");
    let keys = (0..).zip(allocations).map(|(allocation, _)| {
        let declared = sequence_of(model)?;
        let key = declared.initial_value() + allocation * declared.increment_size();
        Ok(JsonValue::Integer(Integer::from(key)))
    });
    keys.collect::<Result<_, _>>().map(JsonValue::Sequence)
}

/// Whether a boundary's tables `removed` and `added` what `amendments` of
/// `target` leave and no more. The one row removed is the target as it started.
/// Its amount is raised, its version with it, and nothing else of it changes. A
/// row with Transaction Time is also kept as it was, but closed where the one
/// that follows it starts.
fn amends(
    model: &DomainModel,
    target: &Target,
    amendments: i64,
    (removed, added): (&[JsonValue], &JsonValue),
) -> Result<bool, Unassembled> {
    let entity = target.entity(model)?;
    let [before] = removed else {
        return Ok(false);
    };
    let amount = entity.attribute(target.amount);
    let amount = amount.ok_or_else(|| format!("{} has no {}", entity.identity(), target.amount))?;
    let (key, amount) = (key(entity)?.column(), amount.column());
    if member(before, key) != Some(&Target::key())
        || member(before, amount) != Some(&target.after(0))
    {
        return Ok(false);
    }
    let version = entity
        .attributes()
        .find(AttributeMetadata::optimistic_locking)
        .map(|version| version.column());
    let raised = revised(before, |column, held| match held {
        _ if column == amount => Some(target.after(amendments.into())),
        JsonValue::Integer(held) if Some(column) == version => {
            let raised = held.as_i64()?.checked_add(amendments)?;
            Some(JsonValue::Integer(raised.into()))
        }
        _ => None,
    });
    let left = match entity.as_of_axis(TemporalDimension::TransactionTime) {
        None => vec![raised],
        Some(axis) => {
            let (start, end) = (axis.start().column(), axis.end().column());
            let mut starts = sequence(Some(added))
                .iter()
                .filter_map(|row| member(row, start));
            let Some(at) = starts.find(|at| Some(*at) != member(before, start)) else {
                return Ok(false);
            };
            let bound =
                |bound, row| revised(row, |column, _| (column == bound).then(|| at.clone()));
            vec![bound(end, before), bound(start, &raised)]
        }
    };
    Ok(same_rows(Some(added), &JsonValue::Sequence(left)))
}

/// `row` with each column `change` answers a value for holding that value.
fn revised(row: &JsonValue, change: impl Fn(&str, &JsonValue) -> Option<JsonValue>) -> JsonValue {
    let JsonValue::Mapping(columns) = row else {
        return row.clone();
    };
    let columns = columns.iter().map(|(column, held)| {
        let held = change(column, held).unwrap_or_else(|| held.clone());
        (column, held)
    });
    object(columns)
}
