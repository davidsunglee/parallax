//! What a boundary's transaction answered, called and left stored, held to the
//! actions its case states. The amounts and keys follow from the row and the key
//! sequence those actions address, which no case states.

use parallax::{AttributeMetadata, DomainModel, TemporalDimension};
use parallax_yaml_json::{Integer, JsonValue};

use super::Grading;
use super::values::{canonical, same_rows, same_table_state};
use crate::case::Case;
use crate::corpus::Unassembled;
use crate::json::{count, index, member, object, on_postgres, sequence, string, text};
use crate::perform::boundary::{Outcome, Target, sequenced};
use crate::perform::write_sequence::key;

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
    let calls = calls(case)?;
    grading.counts("databaseCalls", &calls);
    let attempt = object([
        ("outcome", string(outcome.ended())),
        ("databaseCalls", calls),
    ]);
    grading.equal("attempts", Some(&JsonValue::Sequence(vec![attempt])));
    grading.equal("reads", Some(&answered(case, &actions)?));
    grading.equal("keys", Some(&allocated(model, &actions)?));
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
        Outcome::Aborted => 0,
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
fn calls(case: &Case) -> Result<JsonValue, Unassembled> {
    let Some(stated) = case.then().get("databaseCalls") else {
        return Ok(count(1));
    };
    index(on_postgres(stated).map(canonical).as_ref())
        .map(count)
        .ok_or_else(|| format!("databaseCalls states no count on postgres: {stated:?}"))
}

fn amendments(actions: &[&str]) -> i64 {
    let amendments = actions.iter().map(|action| i64::from(*action == "amend"));
    amendments.sum()
}

/// The amount each read of `actions` answers, those amended before it included.
fn answered(case: &Case, actions: &[&str]) -> Result<JsonValue, Unassembled> {
    let reads = actions.iter().enumerate();
    let amounts = reads
        .filter(|(_, action)| **action == "read")
        .map(|(step, _)| Ok(Target::of(case)?.after(amendments(&actions[..step]).into())));
    amounts.collect::<Result<_, _>>().map(JsonValue::Sequence)
}

/// The keys `actions` allocate, the first ones of a sequence nothing else uses.
fn allocated(model: &DomainModel, actions: &[&str]) -> Result<JsonValue, Unassembled> {
    let allocations = actions.iter().filter(|action| **action == "allocate");
    let keys = (0..).zip(allocations).map(|(allocation, _)| {
        let declared = key(sequenced(model)?)?.key_sequence();
        let declared = declared.ok_or_else(|| "the key has no sequence".to_owned())?;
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
