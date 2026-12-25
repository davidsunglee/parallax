//! What a scenario's steps observed, each held to what its step states.

use parallax::{DomainModel, EntityMetadata};
use parallax_yaml_json::JsonValue;

use super::Grading;
use super::graphs::{ordered_roots, same_graph};
use super::values::{canonical, same_rows};
use crate::case::Case;
use crate::corpus;
use crate::json::{count, index, member, object, sequence, string, text};

pub(super) fn grade(case: &Case, grading: &mut Grading<'_>) {
    let Some(model) = grading.model(case) else {
        return;
    };
    let steps = sequence(case.when().get("scenario"));
    if !case.state_graded() {
        grading.equal("stepDatabaseCalls", Some(&stated_calls(steps)));
    }
    if let Some(errors) = stated_errors(steps) {
        grading.equal("errors", Some(&errors));
    }
    if let Some(affected) = stated_affected(steps) {
        grading.equal("stepAffectedRows", Some(&affected));
    }
    grading.compare("stepRows", |observed| same_step_rows(steps, observed));
    grading.compare("stepGraphs", |observed| {
        same_step_graphs(model, steps, observed)
    });
    let rows = grading.observed("stepRows");
    if !same_objects(model, steps, rows) {
        grading
            .found
            .push(format!("sameObjectAs: published {rows:?}"));
    }
    if let Some(units) = stated_units(case, steps) {
        grading.equal("units", Some(&units));
    }
}

/// The pointer of scenario step `index`.
fn pointer(index: usize) -> String {
    format!("/scenario/{index}")
}

/// The Database Calls each step states, one where it states none.
fn stated_calls(steps: &[JsonValue]) -> JsonValue {
    JsonValue::Sequence(
        steps
            .iter()
            .enumerate()
            .map(|(index, step)| {
                let calls = member(step, "databaseCalls").cloned();
                object([
                    ("at", string(pointer(index))),
                    ("databaseCalls", calls.unwrap_or_else(|| count(1))),
                ])
            })
            .collect(),
    )
}

/// The count each direct predicate write states it affects, in step order; none
/// where no step states one.
fn stated_affected(steps: &[JsonValue]) -> Option<JsonValue> {
    let counts: Vec<JsonValue> = steps
        .iter()
        .enumerate()
        .filter_map(|(index, step)| {
            let affected = member(step, "expectAffectedRows")?.clone();
            Some(object([
                ("at", string(pointer(index))),
                ("affectedRows", affected),
            ]))
        })
        .collect();
    (!counts.is_empty()).then_some(JsonValue::Sequence(counts))
}

/// Each find and each mutate stating rows owns one entry, in step order.
fn same_step_rows(steps: &[JsonValue], observed: Option<&JsonValue>) -> bool {
    let owners: Vec<(usize, &JsonValue)> = steps
        .iter()
        .enumerate()
        .filter(|(_, step)| match member(step, "action") {
            None => member(step, "objectQuery").is_some(),
            action => text(action) == "mutate" && member(step, "expectRows").is_some(),
        })
        .collect();
    let entries = sequence(observed);
    entries.len() == owners.len()
        && entries.iter().zip(owners).all(|(entry, (index, step))| {
            text(member(entry, "at")) == pointer(index)
                && member(step, "expectRows").is_none_or(|expected| {
                    let actual = member(entry, "rows");
                    if ordered(step) {
                        actual.map(canonical) == Some(canonical(expected))
                    } else {
                        same_rows(actual, expected)
                    }
                })
        })
}

fn ordered(step: &JsonValue) -> bool {
    matches!(step, JsonValue::Mapping(step) if ordered_roots(step))
}

/// The read step whose roots scenario step `at` denotes: its own for a read,
/// and the one its `on` names for an action, through any action that names in
/// turn.
fn read_step(steps: &[JsonValue], at: usize) -> Option<usize> {
    let step = steps.get(at)?;
    match (member(step, "action"), member(step, "on")) {
        (Some(_), on @ Some(_)) => {
            let on = index(on).filter(|on| *on < at)?;
            read_step(steps, on)
        }
        _ => Some(at),
    }
}

/// The entity the read step `at` targets.
fn target<'m>(
    model: &'m DomainModel,
    steps: &[JsonValue],
    at: usize,
) -> Option<EntityMetadata<'m>> {
    let query = member(steps.get(at)?, "objectQuery")?;
    corpus::entity(model, text(member(query, "target"))).ok()
}

/// The entity whose nodes the graph step `at` observes keys: a read step's
/// target, and for an access the entity its path ends at.
fn graphed<'m>(
    model: &'m DomainModel,
    steps: &[JsonValue],
    at: usize,
) -> Option<EntityMetadata<'m>> {
    text(member(steps.get(at)?, "path"))
        .split('.')
        .filter(|navigation| !navigation.is_empty())
        .try_fold(
            target(model, steps, read_step(steps, at)?)?,
            |entity, navigation| Some(entity.relationship(navigation)?.target()),
        )
}

/// Whether each step stating a graph observed the one it states, steps in
/// order and each graph read as a whole-read graph is.
fn same_step_graphs(
    model: &DomainModel,
    steps: &[JsonValue],
    observed: Option<&JsonValue>,
) -> bool {
    let stated: Vec<(usize, &JsonValue)> = steps
        .iter()
        .enumerate()
        .filter_map(|(index, step)| member(step, "expectGraph").map(|graph| (index, graph)))
        .collect();
    let entries = sequence(observed);
    entries.len() == stated.len()
        && entries.iter().zip(stated).all(|(entry, (index, stated))| {
            text(member(entry, "at")) == pointer(index)
                && graphed(model, steps, index).is_some_and(|entity| {
                    let graph = member(entry, "graph");
                    same_graph(entity, ordered(&steps[index]), graph, stated)
                })
        })
}

/// The primary-key identities of the rows the read step `at` published, in a
/// fixed order: the values of `column`, or of its target's key columns where
/// the step names none.
fn identities(
    model: &DomainModel,
    steps: &[JsonValue],
    at: usize,
    column: Option<&str>,
    observed: Option<&JsonValue>,
) -> Option<Vec<String>> {
    let entity = target(model, steps, at)?;
    let columns: Vec<&str> = match column {
        Some(column) => vec![column],
        None => entity
            .key_fields()
            .map(|field| entity.field(field).column())
            .collect(),
    };
    let entry = sequence(observed)
        .iter()
        .find(|entry| text(member(entry, "at")) == pointer(at))?;
    let mut keys: Vec<String> = sequence(member(entry, "rows"))
        .iter()
        .map(|row| {
            let key: Vec<Option<&JsonValue>> =
                columns.iter().map(|column| member(row, column)).collect();
            format!("{key:?}")
        })
        .collect();
    keys.sort();
    Some(keys)
}

/// Whether each access stating `sameObjectAs` still denotes the objects the
/// step it names published, compared by primary key as the harness does
/// (`m-case-format` *Per-step lifecycle observables*).
fn same_objects(model: &DomainModel, steps: &[JsonValue], observed: Option<&JsonValue>) -> bool {
    steps.iter().enumerate().all(|(at, step)| {
        let Some(other) = member(step, "sameObjectAs") else {
            return true;
        };
        let column = member(step, "identityAttr").map(|column| text(Some(column)));
        let published = |at| identities(model, steps, read_step(steps, at)?, column, observed);
        let these = published(at);
        these.is_some() && these == index(Some(other)).and_then(published)
    })
}

/// The refusal each submission declaring `expectError` raises, under its
/// pointer, in step order; none where no submission declares one.
fn stated_errors(steps: &[JsonValue]) -> Option<JsonValue> {
    let errors: Vec<JsonValue> = steps
        .iter()
        .enumerate()
        .flat_map(|(index, step)| {
            let submissions = sequence(member(step, "write")).iter().enumerate();
            submissions.filter_map(move |(submission, entry)| {
                let code = member(entry, "expectError")?;
                Some(object([
                    (
                        "at",
                        string(format!("{}/write/{submission}", pointer(index))),
                    ),
                    ("errorClass", code.clone()),
                ]))
            })
        })
        .collect();
    (!errors.is_empty()).then_some(JsonValue::Sequence(errors))
}

/// The fate of each `uow` group the scenario labels: the one `then.units`
/// states, else `committed`, the fate of a group stating none; none where
/// the scenario labels no group.
fn stated_units(case: &Case, steps: &[JsonValue]) -> Option<JsonValue> {
    let units = case.then().get("units");
    let mut labels: Vec<&str> = steps
        .iter()
        .map(|step| text(member(step, "uow")))
        .filter(|label| !label.is_empty())
        .collect();
    labels.sort_unstable();
    labels.dedup();
    let fates = labels.iter().map(|label| {
        let stated = units.and_then(|units| member(units, label)).cloned();
        let committed = || object([("outcome", string("committed"))]);
        (*label, stated.unwrap_or_else(committed))
    });
    (!labels.is_empty()).then(|| object(fates))
}
