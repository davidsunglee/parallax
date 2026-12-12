//! The claimed corpus run against the pinned server through the in-process
//! adapter: every case the described claim selects is answered, and its run
//! envelope agrees with what the case states. A case on the
//! `api-conformance` lane is answered `error`, since the API suite grades
//! it. A case whose trigger is a `when.concurrency` choreography is answered
//! `error` too, and graded on the envelope its replay on two held sessions
//! reports. A conflict case is graded on each attempt's statements, the
//! final attempt's affected rows, its Database Calls and the tables it
//! leaves, and a state-graded scenario on its units, refusals, rows and
//! tables alone.

#[path = "../../claim.rs"]
mod claim;
#[path = "../../goldens.rs"]
mod goldens;

use std::fs;
use std::path::Path;

use goldens::{Read, cases, emitted, get, root, sequence, stated, text};
use parallax_conformance::Adapter;
use parallax_core::{DomainModel, EntityMetadata, entity_named};
use parallax_fixture_db::provisioner;
use parallax_yaml_json::{Integer, JsonValue, Mapping, parse_json, parse_yaml};

/// What a scenario states of each step: its Database Calls and, for a read,
/// the rows it publishes.
fn stated_steps(case: &JsonValue) -> (Vec<JsonValue>, Vec<JsonValue>) {
    let steps = sequence(get(case, "when").and_then(|when| get(when, "scenario")));
    let at = |index: usize| JsonValue::String(format!("/scenario/{index}"));
    let entry = |entries: Vec<(&str, JsonValue)>| {
        JsonValue::Mapping(
            Mapping::from_entries(
                entries
                    .into_iter()
                    .map(|(key, value)| (key.to_owned(), value)),
            )
            .unwrap(),
        )
    };
    (
        steps
            .iter()
            .enumerate()
            .map(|(index, step)| {
                let calls = get(step, "databaseCalls")
                    .cloned()
                    .unwrap_or(JsonValue::Integer(Integer::from(1)));
                entry(vec![("at", at(index)), ("databaseCalls", calls)])
            })
            .collect(),
        steps
            .iter()
            .enumerate()
            .filter_map(|(index, step)| {
                get(step, "expectRows")
                    .map(|rows| entry(vec![("at", at(index)), ("rows", rows.clone())]))
            })
            .collect(),
    )
}

/// `value` as a comparison reads it: every mapping's entries in key order,
/// since a mapping's equality ignores the order its keys are written in.
fn canonical(value: &JsonValue) -> JsonValue {
    match value {
        JsonValue::Mapping(mapping) => {
            let mut entries: Vec<(String, JsonValue)> = mapping
                .iter()
                .map(|(key, value)| (key.to_owned(), canonical(value)))
                .collect();
            entries.sort_by(|(left, _), (right, _)| left.cmp(right));
            JsonValue::Mapping(Mapping::from_entries(entries).unwrap())
        }
        JsonValue::Sequence(items) => JsonValue::Sequence(items.iter().map(canonical).collect()),
        other => other.clone(),
    }
}

/// Rows as their order-insensitive comparison reads them, where `rows` is
/// a list of them.
fn rows(rows: Option<&JsonValue>) -> Option<Vec<String>> {
    let Some(JsonValue::Sequence(rows)) = rows else {
        return None;
    };
    let mut rows: Vec<String> = rows
        .iter()
        .map(|row| format!("{:?}", canonical(row)))
        .collect();
    rows.sort();
    Some(rows)
}

/// A graph as its comparison reads it, where `graph` keys its one root list
/// by the local name of `target`, the entity its query resolves: root lists
/// and relationship collections as multisets, every other list in order,
/// and each mapping's keys in any order. None where `graph` keys any other
/// root.
fn graph(target: EntityMetadata<'_>, graph: Option<&JsonValue>) -> Option<JsonValue> {
    let Some(JsonValue::Mapping(roots)) = graph else {
        return None;
    };
    let entries = roots
        .iter()
        .map(|(name, nodes)| {
            (name == target.identity().name()).then(|| (name.to_owned(), multiset(target, nodes)))
        })
        .collect::<Option<Vec<_>>>()?;
    Some(canonical(&JsonValue::Mapping(
        Mapping::from_entries(entries).unwrap(),
    )))
}

/// The nodes of `entity` that `nodes` lists, in a fixed order.
fn multiset(entity: EntityMetadata<'_>, nodes: &JsonValue) -> JsonValue {
    let JsonValue::Sequence(nodes) = nodes else {
        return nodes.clone();
    };
    let mut nodes: Vec<JsonValue> = nodes.iter().map(|value| node(entity, value)).collect();
    nodes.sort_by_cached_key(|node| format!("{node:?}"));
    JsonValue::Sequence(nodes)
}

/// A node of `entity` as its comparison reads it.
fn node(entity: EntityMetadata<'_>, value: &JsonValue) -> JsonValue {
    let JsonValue::Mapping(members) = value else {
        return canonical(value);
    };
    let entries = members.iter().map(|(name, value)| {
        let value = match entity.relationship(name) {
            Some(relationship) => {
                let target = relationship.target();
                match value {
                    JsonValue::Sequence(_) => multiset(target, value),
                    _ => node(target, value),
                }
            }
            None => canonical(value),
        };
        (name.to_owned(), value)
    });
    canonical(&JsonValue::Mapping(Mapping::from_entries(entries).unwrap()))
}

/// The model the case at `path` reads.
fn model(path: &Path, case: &JsonValue) -> DomainModel {
    let model = root()
        .join("core/compatibility")
        .join(text(get(case, "model")));
    parallax_descriptor::from_yaml(&fs::read_to_string(&model).unwrap())
        .unwrap_or_else(|error| panic!("{}: its model is refused: {error}", path.display()))
}

fn same_table_state(observed: Option<&JsonValue>, stated: &JsonValue) -> bool {
    let (Some(JsonValue::Mapping(observed)), JsonValue::Mapping(stated)) = (observed, stated)
    else {
        return false;
    };
    stated.iter().all(|(schema, tables)| {
        let JsonValue::Mapping(tables) = tables else {
            return false;
        };
        tables.iter().all(|(table, stated)| {
            observed
                .get(schema)
                .and_then(|observed| get(observed, table))
                .is_some_and(|observed| rows(Some(observed)) == rows(Some(stated)))
        })
    })
}

/// Whether `stepRows` holds an entry for each step owning one and for no
/// other, in step order, and each step stating rows published the ones it
/// states, in any order. A read step owns an entry, as does a `mutate`
/// stating rows.
fn same_step_rows(steps: &[JsonValue], observed: Option<&JsonValue>, stated: &[JsonValue]) -> bool {
    let owners: Vec<JsonValue> = steps
        .iter()
        .enumerate()
        .filter(|(_, step)| match get(step, "action") {
            None => get(step, "objectQuery").is_some(),
            Some(action) => text(Some(action)) == "mutate" && get(step, "expectRows").is_some(),
        })
        .map(|(index, _)| JsonValue::String(format!("/scenario/{index}")))
        .collect();
    let observed = sequence(observed);
    observed
        .iter()
        .map(|observed| get(observed, "at"))
        .eq(owners.iter().map(Some))
        && stated.iter().all(|stated| {
            observed
                .iter()
                .find(|observed| get(observed, "at") == get(stated, "at"))
                .is_some_and(|observed| rows(get(observed, "rows")) == rows(get(stated, "rows")))
        })
}

/// The statements `statements` lists, each child level's binds in a fixed
/// order: a read step's statements after its first are levels over keys
/// gathered from their parents, a set compared in any order
/// (`m-case-format`).
fn unordered(statements: Vec<Read>) -> Vec<Read> {
    let mut previous: Option<String> = None;
    statements
        .into_iter()
        .map(|(pointer, purpose, sql, binds)| {
            let child = pointer.ends_with("objectQuery") && previous.as_ref() == Some(&pointer);
            previous = Some(pointer.clone());
            let binds = match binds {
                JsonValue::Sequence(binds) if child => JsonValue::Sequence(
                    binds
                        .into_iter()
                        .map(|bind| match bind {
                            JsonValue::Sequence(mut keys) => {
                                keys.sort_by_cached_key(|key| format!("{key:?}"));
                                JsonValue::Sequence(keys)
                            }
                            bind => bind,
                        })
                        .collect(),
                ),
                binds => binds,
            };
            (pointer, purpose, sql, binds)
        })
        .collect()
}

/// The read step whose roots scenario step `index` denotes: its own for a
/// read, and the one its `on` names for an action, through any action that
/// names in turn.
fn read_step(steps: &[JsonValue], index: usize) -> usize {
    match (get(&steps[index], "action"), get(&steps[index], "on")) {
        (Some(_), Some(JsonValue::Integer(on))) => {
            read_step(steps, usize::try_from(on.as_i64().unwrap()).unwrap())
        }
        _ => index,
    }
}

/// The entity whose nodes the graph step `index` observes keys: a read
/// step's target, and for an access the entity its path ends at.
fn graphed<'m>(model: &'m DomainModel, steps: &[JsonValue], index: usize) -> EntityMetadata<'m> {
    let read = &steps[read_step(steps, index)];
    let target = text(get(read, "objectQuery").and_then(|query| get(query, "target")));
    let mut entity = entity_named(model, target).unwrap();
    for hop in text(get(&steps[index], "path"))
        .split('.')
        .filter(|hop| !hop.is_empty())
    {
        entity = entity.relationship(hop).unwrap().target();
    }
    entity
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
        .filter_map(|(index, step)| get(step, "expectGraph").map(|graph| (index, graph)))
        .collect();
    let observed = sequence(observed);
    observed.len() == stated.len()
        && observed
            .iter()
            .zip(&stated)
            .all(|(observed, (index, stated))| {
                let entity = graphed(model, steps, *index);
                let expected = graph(entity, Some(stated));
                text(get(observed, "at")) == format!("/scenario/{index}")
                    && expected.is_some()
                    && graph(entity, get(observed, "graph")) == expected
            })
}

/// The primary-key identities of the rows the read step `index` published,
/// in a fixed order: the values of `column`, or of its target's key columns
/// where the step names none.
fn identities(
    model: &DomainModel,
    steps: &[JsonValue],
    index: usize,
    column: Option<&str>,
    observed: Option<&JsonValue>,
) -> Option<Vec<String>> {
    let read = &steps[index];
    let target = text(get(read, "objectQuery").and_then(|query| get(query, "target")));
    let entity = entity_named(model, target).ok()?;
    let columns: Vec<String> = match column {
        Some(column) => vec![column.to_owned()],
        None => entity
            .key_members()
            .map(|member| entity.member(member).column().to_owned())
            .collect(),
    };
    let at = JsonValue::String(format!("/scenario/{index}"));
    let rows = sequence(observed)
        .iter()
        .find(|entry| get(entry, "at") == Some(&at))
        .map(|entry| sequence(get(entry, "rows")))?;
    let mut keys: Vec<String> = rows
        .iter()
        .map(|row| {
            let key: Vec<Option<&JsonValue>> =
                columns.iter().map(|column| get(row, column)).collect();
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
    steps.iter().enumerate().all(|(index, step)| {
        let Some(JsonValue::Integer(other)) = get(step, "sameObjectAs") else {
            return true;
        };
        let column = get(step, "identityAttr").map(|column| text(Some(column)));
        let other = read_step(steps, usize::try_from(other.as_i64().unwrap()).unwrap());
        let these = identities(model, steps, read_step(steps, index), column, observed);
        these.is_some() && these == identities(model, steps, other, column, observed)
    })
}

/// The refusal each submission declaring `expectError` raises, under its
/// pointer, in step order; none where no submission declares one.
fn stated_errors(steps: &[JsonValue]) -> Option<JsonValue> {
    let errors: Vec<JsonValue> = steps
        .iter()
        .enumerate()
        .flat_map(|(index, step)| {
            sequence(get(step, "write")).iter().enumerate().filter_map(
                move |(submission, entry)| {
                    get(entry, "expectError").map(|code| {
                        JsonValue::Mapping(
                            Mapping::from_entries([
                                (
                                    "at".to_owned(),
                                    JsonValue::String(format!(
                                        "/scenario/{index}/write/{submission}"
                                    )),
                                ),
                                ("errorClass".to_owned(), code.clone()),
                            ])
                            .unwrap(),
                        )
                    })
                },
            )
        })
        .collect();
    (!errors.is_empty()).then_some(JsonValue::Sequence(errors))
}

/// The fate of each `uow` group the scenario labels: the one `then.units`
/// states, else `committed`, the fate of a group stating none; none where
/// the scenario labels no group.
fn stated_units(case: &JsonValue, then: &JsonValue) -> Option<JsonValue> {
    let steps = sequence(get(case, "when").and_then(|when| get(when, "scenario")));
    let labels = steps
        .iter()
        .map(|step| text(get(step, "uow")))
        .filter(|label| !label.is_empty());
    let entries = labels.fold(Vec::<(String, JsonValue)>::new(), |mut entries, label| {
        if !entries.iter().any(|(held, _)| held == label) {
            let fate = get(then, "units")
                .and_then(|units| get(units, label))
                .cloned()
                .unwrap_or_else(|| {
                    JsonValue::Mapping(
                        Mapping::from_entries([(
                            "outcome".to_owned(),
                            JsonValue::String("committed".to_owned()),
                        )])
                        .unwrap(),
                    )
                });
            entries.push((label.to_owned(), fate));
        }
        entries
    });
    (!entries.is_empty()).then(|| JsonValue::Mapping(Mapping::from_entries(entries).unwrap()))
}

/// Each per-step observation of a scenario, whether it agrees with what
/// the case states, and what it reports.
fn scenario_checks(
    path: &Path,
    case: &JsonValue,
    then: &JsonValue,
    observations: Option<&JsonValue>,
) -> Vec<(bool, String)> {
    let observed = |key| observations.and_then(|observations| get(observations, key));
    let (calls, step_rows) = stated_steps(case);
    let model = model(path, case);
    let steps = sequence(get(case, "when").and_then(|when| get(when, "scenario")));
    let state_graded = text(get(case, "grading")) == "state";
    vec![
        (
            if state_graded {
                observed("stepDatabaseCalls").is_none()
            } else {
                observed("stepDatabaseCalls").map(canonical)
                    == Some(canonical(&JsonValue::Sequence(calls)))
            },
            format!(
                "stepDatabaseCalls: observed {:?}",
                observed("stepDatabaseCalls")
            ),
        ),
        (
            observed("errors").map(canonical)
                == stated_errors(steps).map(|errors| canonical(&errors)),
            format!("errors: observed {:?}", observed("errors")),
        ),
        (
            same_step_rows(steps, observed("stepRows"), &step_rows),
            format!("stepRows: observed {:?}", observed("stepRows")),
        ),
        (
            same_step_graphs(&model, steps, observed("stepGraphs")),
            format!("stepGraphs: observed {:?}", observed("stepGraphs")),
        ),
        (
            same_objects(&model, steps, observed("stepRows")),
            "sameObjectAs".to_owned(),
        ),
        (
            observed("units").map(canonical) == stated_units(case, then).as_ref().map(canonical),
            format!("units: observed {:?}", observed("units")),
        ),
    ]
}

/// Every disagreement between a claimed case and its run envelope.
fn disagreements(path: &Path, case: &JsonValue, envelope: &JsonValue) -> Vec<String> {
    let then = get(case, "then")
        .cloned()
        .unwrap_or(JsonValue::Mapping(Mapping::default()));
    let observations = get(envelope, "observations");
    let observed = |key| observations.and_then(|observations| get(observations, key));
    let mut found = Vec::new();
    let mut check = |agrees: bool, what: &str| {
        if !agrees {
            found.push(what.to_owned());
        }
    };
    let shape = text(get(case, "shape"));
    if shape == "rejected" {
        check(
            observed("rejectedRule") == get(&then, "rejectedRule"),
            "rejectedRule",
        );
        return found;
    }
    let emitted = unordered(emitted(envelope));
    let stated = unordered(stated(case, &then));
    check(
        emitted == stated,
        &format!("statements: emitted {emitted:?}, stated {stated:?}"),
    );
    let calls = match (shape, get(&then, "databaseCalls")) {
        (_, Some(calls)) => calls.clone(),
        ("error", None) => JsonValue::Integer(Integer::from(
            i64::try_from(sequence(get(&then, "statements")).len()).unwrap(),
        )),
        _ => JsonValue::Integer(Integer::from(1)),
    };
    // A state-graded scenario's Database Calls may be stated and are not
    // graded (`m-case-format` *State-graded scenarios*).
    check(
        text(get(case, "grading")) == "state" || observed("databaseCalls") == Some(&calls),
        &format!(
            "databaseCalls: observed {:?}, stated {calls:?}",
            observed("databaseCalls")
        ),
    );
    if shape == "conflict" {
        let last = sequence(get(case, "when").and_then(|when| get(when, "attempts")))
            .last()
            .and_then(|attempt| get(attempt, "affectedRows"));
        check(
            last.is_some() && observed("affectedRows") == last,
            &format!("affectedRows: observed {:?}", observed("affectedRows")),
        );
    }
    if let Some(stated_rows) = get(&then, "rows") {
        check(
            rows(observed("rows")) == rows(Some(stated_rows)),
            &format!("rows: observed {:?}", observed("rows")),
        );
    }
    if let Some(stated_graph) = get(&then, "graph") {
        let model = model(path, case);
        let target = text(
            get(case, "when")
                .and_then(|when| get(when, "objectQuery"))
                .and_then(|query| get(query, "target")),
        );
        let target = entity_named(&model, target)
            .unwrap_or_else(|error| panic!("{}: its target is refused: {error}", path.display()));
        let stated = graph(target, Some(stated_graph));
        check(
            stated.is_some() && graph(target, observed("graph")) == stated,
            &format!("graph: observed {:?}", observed("graph")),
        );
    }
    let issues = |stated: Option<&JsonValue>| stated.map(canonical);
    check(
        issues(observed("storedDataIssues")) == issues(get(&then, "storedDataIssues")),
        &format!(
            "storedDataIssues: observed {:?}",
            observed("storedDataIssues")
        ),
    );
    if let Some(page) = get(&then, "page") {
        check(
            observed("page") == Some(page),
            &format!("page: observed {:?}", observed("page")),
        );
    }
    if let Some(state) = get(&then, "tableState") {
        check(
            same_table_state(observed("tableState"), state),
            &format!("tableState: observed {:?}", observed("tableState")),
        );
    }
    if shape == "scenario" {
        for (agrees, what) in scenario_checks(path, case, &then, observations) {
            check(agrees, &what);
        }
    }
    if let Some(class) = get(&then, "errorClass") {
        check(observed("errorClass") == Some(class), "errorClass");
        let native = get(&then, "nativeCode").and_then(|codes| get(codes, "postgres"));
        check(observed("nativeCode") == native, "nativeCode");
    }
    found
}

/// What one node's step of a choreography observed, by round and node.
fn outcome<'e>(envelope: &'e JsonValue, round: usize, node: &str) -> Option<&'e JsonValue> {
    let observations = get(envelope, "observations");
    sequence(observations.and_then(|observations| get(observations, "rounds")))
        .get(round)
        .and_then(|round| get(round, node))
}

/// Every error a replay reports, by the round and node it is filed under.
fn raised(envelope: &JsonValue) -> Vec<(usize, &'static str, &JsonValue)> {
    let observations = get(envelope, "observations");
    sequence(observations.and_then(|observations| get(observations, "rounds")))
        .iter()
        .enumerate()
        .flat_map(|(index, round)| {
            ["A", "B"].into_iter().filter_map(move |node| {
                get(round, node)
                    .and_then(|outcome| get(outcome, "error"))
                    .map(|error| (index, node, error))
            })
        })
        .collect()
}

fn marked_to_raise(step: &JsonValue, dialect: &str) -> bool {
    match get(step, "raises") {
        Some(JsonValue::Bool(marked)) => *marked,
        Some(marks) => get(marks, dialect) == Some(&JsonValue::Bool(true)),
        None => false,
    }
}

/// Every disagreement between a choreographed case and its replay: every
/// stated statement presented, every blocking step seen waiting, every
/// step outcome the shape grades, and the tables it states. An error case
/// raised exactly one error, on a step it marks `raises` for Postgres, of
/// the category and native code it states; a success case raised none, each
/// read step observed the rows it states and each write step the counts it
/// states.
fn replay_disagreements(case: &JsonValue, envelope: &JsonValue) -> Vec<String> {
    let then = get(case, "then")
        .cloned()
        .unwrap_or(JsonValue::Mapping(Mapping::default()));
    let rounds = sequence(
        get(case, "when")
            .and_then(|when| get(when, "concurrency"))
            .and_then(|concurrency| get(concurrency, "rounds")),
    );
    let steps: Vec<(usize, &str, &JsonValue)> = rounds
        .iter()
        .enumerate()
        .flat_map(|(index, round)| {
            ["A", "B"]
                .into_iter()
                .filter_map(move |node| get(round, node).map(|step| (index, node, step)))
        })
        .collect();
    let mut found = Vec::new();
    let emitted = emitted(envelope);
    let stated = stated(case, &then);
    if emitted != stated {
        found.push(format!(
            "statements: emitted {emitted:?}, stated {stated:?}"
        ));
    }
    let raised = raised(envelope);
    for (index, node, step) in &steps {
        let observed = outcome(envelope, *index, node);
        let committed_after_raising = text(get(step, "kind")) == "commit"
            && raised
                .iter()
                .any(|(at, raiser, _)| raiser == node && at < index);
        if observed.is_none() && !committed_after_raising {
            found.push(format!("round {index} node {node}: no outcome"));
        }
        if get(step, "blocks") == Some(&JsonValue::Bool(true))
            && observed.and_then(|observed| get(observed, "waited")) != Some(&JsonValue::Bool(true))
        {
            found.push(format!("round {index} node {node}: never seen waiting"));
        }
        if let Some(expected) = get(step, "expectRows") {
            let rows_observed = observed.and_then(|observed| get(observed, "rows"));
            if rows(rows_observed) != rows(Some(expected)) {
                found.push(format!("round {index} node {node}: rows {rows_observed:?}"));
            }
        }
        if let Some(expected) = get(step, "affectedRows") {
            let counted = observed.and_then(|observed| get(observed, "affectedRows"));
            if counted != Some(expected) {
                found.push(format!(
                    "round {index} node {node}: affectedRows {counted:?}"
                ));
            }
        }
    }
    match (text(get(case, "shape")), raised.as_slice()) {
        ("error", [(index, node, error)]) => {
            let marked = rounds
                .get(*index)
                .and_then(|round| get(round, node))
                .is_some_and(|step| marked_to_raise(step, "postgres"));
            if !marked {
                found.push(format!(
                    "round {index} node {node}: raised on a step the case does not mark `raises` for postgres"
                ));
            }
            let native = get(&then, "nativeCode").and_then(|codes| get(codes, "postgres"));
            if get(error, "errorClass") != get(&then, "errorClass")
                || get(error, "nativeCode") != native
            {
                found.push(format!("error: raised {error:?}"));
            }
        }
        ("concurrencySuccess", []) => {}
        (_, raised) => found.push(format!("raised {raised:?}")),
    }
    if let Some(state) = get(&then, "tableState") {
        let observed =
            get(envelope, "observations").and_then(|observations| get(observations, "tableState"));
        if !same_table_state(observed, state) {
            found.push(format!("tableState: observed {observed:?}"));
        }
    }
    found
}

#[test]
fn every_claimed_case_runs_as_it_states() {
    let root = root();
    let adapter = Adapter::load(&root)
        .unwrap()
        .with_provisioner(provisioner());
    let capabilities = claim::capabilities(&adapter);
    let mut graded = 0;
    let failures: Vec<String> = cases(&root)
        .iter()
        .filter_map(|path| {
            let case = parse_yaml(&fs::read_to_string(path).unwrap()).unwrap();
            claim::claims(&capabilities, "run", "postgres", &case).then_some((path, case))
        })
        .filter_map(|(path, case)| {
            graded += 1;
            let envelope = parse_json(&adapter.run(path, "pg-full").unwrap().to_json()).unwrap();
            let name = path.file_stem().unwrap().to_string_lossy().into_owned();
            let on_api_lane = text(get(&case, "lane")) == "api-conformance";
            let choreographed = get(&case, "when")
                .and_then(|when| get(when, "concurrency"))
                .is_some();
            match text(get(&envelope, "status")) {
                "error" if on_api_lane => None,
                "error" if choreographed => {
                    let replayed =
                        parse_json(&adapter.replay(path, "pg-full").unwrap().to_json()).unwrap();
                    let found = match text(get(&replayed, "status")) {
                        "ok" => replay_disagreements(&case, &replayed),
                        status => vec![format!(
                            "replay {status} {:?}",
                            sequence(get(&replayed, "diagnostics"))
                                .first()
                                .and_then(|diagnostic| get(diagnostic, "message"))
                        )],
                    };
                    (!found.is_empty()).then(|| format!("{name}: {}", found.join("; ")))
                }
                "ok" if !on_api_lane => {
                    let found = disagreements(path, &case, &envelope);
                    (!found.is_empty()).then(|| format!("{name}: {}", found.join("; ")))
                }
                status => Some(format!(
                    "{name}: {status} {:?}",
                    sequence(get(&envelope, "diagnostics"))
                        .first()
                        .and_then(|diagnostic| get(diagnostic, "message"))
                )),
            }
        })
        .collect();
    assert!(
        failures.is_empty(),
        "{} cases disagree:\n{}",
        failures.len(),
        failures.join("\n")
    );
    assert!(graded > 0, "the claim selects a case");
}

/// A replay of the case whose file name starts with `prefix`, reporting
/// `error` under `round` and `node` and every other stated step answering
/// cleanly.
fn replay_raising(prefix: &str, round: usize, node: &str, error: &str) -> (JsonValue, JsonValue) {
    let path = cases(&root())
        .into_iter()
        .find(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(prefix)
        })
        .unwrap();
    let case = parse_yaml(&fs::read_to_string(path).unwrap()).unwrap();
    let stated = sequence(
        get(&case, "when")
            .and_then(|when| get(when, "concurrency"))
            .and_then(|concurrency| get(concurrency, "rounds")),
    );
    let rounds: Vec<String> = (0..stated.len().max(round + 1))
        .map(|index| {
            let outcomes: Vec<String> = ["A", "B"]
                .into_iter()
                .filter_map(|candidate| {
                    if (index, candidate) == (round, node) {
                        Some(format!(r#""{candidate}": {{"error": {error}}}"#))
                    } else {
                        stated
                            .get(index)
                            .and_then(|step| get(step, candidate))
                            .map(|_| format!(r#""{candidate}": {{}}"#))
                    }
                })
                .collect();
            format!("{{{}}}", outcomes.join(", "))
        })
        .collect();
    let envelope = parse_json(&format!(
        r#"{{"observations": {{"rounds": [{}]}}}}"#,
        rounds.join(", ")
    ))
    .unwrap();
    (case, envelope)
}

/// Whether grading `prefix`'s replay, raising `error` under `round` and
/// `node`, refuses the step as one the case does not mark.
fn refused_as_unmarked(prefix: &str, round: usize, node: &str, error: &str) -> bool {
    let (case, envelope) = replay_raising(prefix, round, node, error);
    replay_disagreements(&case, &envelope)
        .iter()
        .any(|found| found.contains("does not mark `raises`"))
}

#[test]
fn a_replay_must_raise_its_error_on_a_step_the_case_marks() {
    let lock_wait = r#"{"errorClass": "lockWaitTimeout", "nativeCode": "55P03"}"#;
    let unmarked = |round, node| refused_as_unmarked("m-db-error-006-", round, node, lock_wait);
    assert!(!unmarked(1, "B"), "the contending update raises");
    assert!(unmarked(0, "A"), "the uncontended update cannot raise");
    assert!(
        unmarked(2, "B"),
        "an error filed after its step is no step's"
    );
}

#[test]
fn a_replay_must_raise_its_error_on_a_step_marked_for_postgres() {
    let serialization = r#"{"errorClass": "deadlock", "nativeCode": "40001"}"#;
    let unmarked = |round, node| refused_as_unmarked("m-db-error-009-", round, node, serialization);
    assert!(!unmarked(2, "A"), "Postgres refuses the cycle at commit");
    assert!(
        unmarked(1, "A"),
        "a crossed write is marked for MariaDB alone"
    );
}
