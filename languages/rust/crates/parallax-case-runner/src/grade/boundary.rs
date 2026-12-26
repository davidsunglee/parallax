//! What a boundary's transaction answered, called and left stored, held to the
//! actions its case states. The amounts and keys follow from the row and the key
//! sequence those actions address, which no case states.

use parallax::{DomainModel, TemporalDimension};
use parallax_yaml_json::{Integer, JsonValue};

use super::Grading;
use super::values::same_table_state;
use crate::case::Case;
use crate::corpus::Unassembled;
use crate::json::{count, index, member, sequence, string, text};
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
    grading.counts("attempts", &count(1));
    match then.get("databaseCalls") {
        Some(stated) => grading.counts("databaseCalls", stated),
        None => grading.compare("databaseCalls", |observed| index(observed).is_some()),
    }
    grading.equal("reads", Some(&answered(case, &actions)?));
    grading.equal("keys", Some(&allocated(model, &actions)?));
    grading.equal("sessionDefault", case.given().get("sessionDefault"));
    if let Some(stated) = then.get("executionLifecycle") {
        grading.equal("executionLifecycle", Some(stated));
    }

    let amendments = match outcome {
        Outcome::Committed => amendments(&actions),
        Outcome::Aborted => 0,
    };
    let stored = then.get("tableState");
    if let Some(stated) = stored {
        grading.compare("tableState", |observed| same_table_state(observed, stated));
    }
    let changed = Changed {
        removed: sequence(grading.observed("removed")),
        added: sequence(grading.observed("added")),
    };
    let left = if actions.contains(&"insert") {
        // Its keys are graded by the tables the case states.
        stored.is_some()
    } else if amendments == 0 {
        changed.removed.is_empty() && changed.added.is_empty()
    } else {
        changed.amends(model, Target::of(case)?, amendments)?
    };
    if !left {
        grading.found.push(format!(
            "stored: the boundary {} and removed {:?} and added {:?}",
            outcome.name(),
            changed.removed,
            changed.added
        ));
    }
    Ok(())
}

fn amendments(actions: &[&str]) -> i128 {
    let amendments = actions.iter().map(|action| i128::from(*action == "amend"));
    amendments.sum()
}

/// The amount each read of `actions` answers, those amended before it included.
fn answered(case: &Case, actions: &[&str]) -> Result<JsonValue, Unassembled> {
    let reads = actions.iter().enumerate();
    let amounts = reads
        .filter(|(_, action)| **action == "read")
        .map(|(step, _)| Ok(Target::of(case)?.after(amendments(&actions[..step]))));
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

/// The rows a boundary's tables lost and gained.
struct Changed<'o> {
    removed: &'o [JsonValue],
    added: &'o [JsonValue],
}

impl Changed<'_> {
    /// Whether they are what `amendments` of `target` leave and no more: one
    /// current row that held the amount it started at and one that holds the
    /// amount raised, beside the milestones closed, each a row of `target`.
    fn amends(
        &self,
        model: &DomainModel,
        target: &Target,
        amendments: i128,
    ) -> Result<bool, Unassembled> {
        let entity = target.entity(model)?;
        let named = |name| {
            let attribute = entity.attribute(name);
            attribute.ok_or_else(|| format!("{} has no {name}", entity.identity()))
        };
        let (key, amount) = (key(entity)?.column(), named(target.amount)?.column());
        let ends = entity.as_of_axis(TemporalDimension::TransactionTime);
        let ends = ends.map(|axis| axis.end().column());
        let current = |rows: &[JsonValue]| -> Vec<JsonValue> {
            let rows = rows
                .iter()
                .filter(|row| ends.is_none_or(|ends| text(member(row, ends)) == "infinity"));
            rows.filter_map(|row| member(row, amount).cloned())
                .collect()
        };
        let mut rows = self.removed.iter().chain(self.added);
        Ok(rows.all(|row| member(row, key) == Some(&Target::key()))
            && current(self.removed) == [target.after(0)]
            && current(self.added) == [target.after(amendments)])
    }
}
