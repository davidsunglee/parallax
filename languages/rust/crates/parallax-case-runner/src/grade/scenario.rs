//! What a scenario's steps observed, each held to what its step states.

use parallax::{DomainModel, EntityMetadata};
use parallax_yaml_json::JsonValue;

use super::Grading;
use super::graphs::{ordered_roots, same_graph};
use super::values::{canonical, same_rows};
use crate::case::Case;
use crate::corpus;
use crate::json::{count, index, member, object, record, sequence, string, text};
use crate::observations::Witnessed;

pub(super) fn grade(case: &Case, grading: &mut Grading<'_>) {
    let Some(model) = grading.model(case) else {
        return;
    };
    let steps = sequence(case.when().get("scenario"));
    if !case.state_graded() {
        let calls = owners(steps, |_, step| {
            let calls = member(step, "databaseCalls").cloned();
            Some(calls.unwrap_or_else(|| count(1)))
        });
        grading.per_step(
            "stepDatabaseCalls",
            "databaseCalls",
            &calls,
            |stated, calls| calls == stated,
        );
    }
    let affected = owners(steps, |_, step| member(step, "expectAffectedRows"));
    grading.per_step(
        "stepAffectedRows",
        "affectedRows",
        &affected,
        |stated, rows| rows == *stated,
    );
    let rows = owners(steps, |_, step| owns_rows(step).then_some(step));
    grading.per_step("stepRows", "rows", &rows, |step, rows| {
        published(step, rows)
    });
    let graphs = owners(steps, |index, step| {
        member(step, "expectGraph").map(|graph| (index, graph))
    });
    grading.per_step("stepGraphs", "graph", &graphs, |(index, stated), graph| {
        graphed(model, steps, *index)
            .is_some_and(|entity| same_graph(entity, ordered(&steps[*index]), Some(graph), stated))
    });
    let errors = stated_errors(steps);
    if !errors.is_empty() {
        grading.compare("errors", |observed| same_errors(&errors, observed));
    }
    let rows = grading.observations.observed().get("stepRows");
    if !same_objects(model, steps, rows) {
        grading
            .found
            .push(format!("sameObjectAs: published {rows:?}"));
    }
    if let Some(units) = stated_units(case, steps) {
        grading.equal("units", Some(&units));
    }
    if let Some(witnessed) = grading.observations.witnessed() {
        let Witnessed {
            kept,
            loaded,
            unchanged,
        } = witnessed;
        let naming = |name: &'static str, stated: &dyn Fn(usize) -> bool| -> Vec<_> {
            let naming = steps.iter().enumerate();
            let naming = naming.filter(|(_, step)| member(step, name).is_some());
            naming.map(|(at, _)| (at, stated(at))).collect()
        };
        for (key, witnessed, stated) in [
            ("sameObjectAs", kept, naming("sameObjectAs", &|_| true)),
            ("path", loaded, naming("path", &|at| included(steps, at))),
            ("storage", unchanged, naming("value", &|_| true)),
        ] {
            if *witnessed != stated {
                let found = format!("{key}: the run witnessed {witnessed:?}");
                grading.found.push(found);
            }
        }
    }
}

/// The pointer of scenario step `index`.
fn pointer(index: usize) -> String {
    format!("/scenario/{index}")
}

/// Each step that owns an entry of a per-step array, by its pointer, and what
/// `owned` says it states there.
fn owners<'s, T>(
    steps: &'s [JsonValue],
    owned: impl Fn(usize, &'s JsonValue) -> Option<T>,
) -> Vec<(String, T)> {
    steps
        .iter()
        .enumerate()
        .filter_map(|(index, step)| Some((pointer(index), owned(index, step)?)))
        .collect()
}

impl Grading<'_> {
    /// Holds the per-step array `key` to `owners`: one `{at, <name>}` entry for
    /// each, in step order, whose `name` `agrees` with what the step states. An
    /// array no step owns an entry of is one the case does not state.
    fn per_step<T>(
        &mut self,
        key: &'static str,
        name: &str,
        owners: &[(String, T)],
        agrees: impl Fn(&T, &JsonValue) -> bool,
    ) {
        if owners.is_empty() {
            return;
        }
        self.compare(key, |observed| {
            let entries = sequence(observed);
            entries.len() == owners.len()
                && entries
                    .iter()
                    .zip(owners)
                    .all(|(entry, (pointer, stated))| {
                        record(entry, ["at", name]).is_some_and(|[at, observed]| {
                            text(Some(at)) == pointer && agrees(stated, observed)
                        })
                    })
        });
    }
}

/// Whether `step` owns a `stepRows` entry: a find does, and a `mutate` stating
/// rows.
fn owns_rows(step: &JsonValue) -> bool {
    match member(step, "action") {
        None => member(step, "objectQuery").is_some(),
        action => text(action) == "mutate" && member(step, "expectRows").is_some(),
    }
}

/// Whether `rows` is a list of rows, and the one `step` states where it states
/// one.
fn published(step: &JsonValue, rows: &JsonValue) -> bool {
    match member(step, "expectRows") {
        None => matches!(rows, JsonValue::Sequence(rows)
            if rows.iter().all(|row| matches!(row, JsonValue::Mapping(_)))),
        Some(expected) if ordered(step) => canonical(rows) == canonical(expected),
        Some(expected) => same_rows(Some(rows), expected),
    }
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

/// The relationships leading from the roots scenario step `at` denotes to the
/// objects it holds: those of each `access` it derives through, itself
/// included.
fn path(steps: &[JsonValue], at: usize) -> Vec<&str> {
    let Some(step) = steps.get(at) else {
        return Vec::new();
    };
    let on = index(member(step, "on")).filter(|on| *on < at);
    let before = on.map_or_else(Vec::new, |on| path(steps, on));
    let own = text(member(step, "path")).split('.');
    let own = own.filter(|navigation| !navigation.is_empty());
    before.into_iter().chain(own).collect()
}

/// Whether an Include Path of the read the access `at` denotes covers the
/// relationships it follows. A narrowed segment loads a view of its own.
fn included(steps: &[JsonValue], at: usize) -> bool {
    let read = read_step(steps, at).and_then(|read| member(&steps[read], "objectQuery"));
    let includes = sequence(read.and_then(|query| member(query, "includes")));
    let path = path(steps, at);
    includes.iter().any(|include| {
        let segments = sequence(member(include, "segments"));
        segments.len() >= path.len()
            && segments.iter().zip(&path).all(|(segment, navigation)| {
                let relationship = text(member(segment, "rel")).rsplit('.').next();
                relationship == Some(navigation) && member(segment, "narrowTo").is_none()
            })
    })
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
    path(steps, at).into_iter().try_fold(
        target(model, steps, read_step(steps, at)?)?,
        |entity, navigation| Some(entity.relationship(navigation)?.target()),
    )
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

/// The refusal each step or submission declaring `expectError` raises, under
/// its pointer, in step order.
fn stated_errors(steps: &[JsonValue]) -> Vec<(String, &JsonValue)> {
    steps
        .iter()
        .enumerate()
        .flat_map(|(index, step)| {
            let submissions = sequence(member(step, "write")).iter().enumerate();
            let submissions = submissions
                .map(move |(at, entry)| (format!("{}/write/{at}", pointer(index)), entry));
            std::iter::once((pointer(index), step)).chain(submissions)
        })
        .filter_map(|(at, declaring)| Some((at, member(declaring, "expectError")?)))
        .collect()
}

/// Whether `observed` reports each error `stated`, in order. An entry may carry
/// the implementation's own error as `native`, which no case states.
fn same_errors(stated: &[(String, &JsonValue)], observed: Option<&JsonValue>) -> bool {
    let entries = sequence(observed);
    entries.len() == stated.len()
        && entries.iter().zip(stated).all(|(entry, (pointer, code))| {
            record(entry, ["at", "errorClass"])
                .or_else(|| {
                    let [at, class, _] = record(entry, ["at", "errorClass", "native"])?;
                    Some([at, class])
                })
                .is_some_and(|[at, class]| text(Some(at)) == pointer && class == *code)
        })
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
