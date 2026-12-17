//! The run sweep grades claimed cases against the pinned server. It checks
//! dispatch alone for API cases and replays choreographies on two sessions.

#[path = "../../claim.rs"]
mod claim;
#[path = "../../comparison.rs"]
mod comparison;
#[path = "../../goldens.rs"]
mod goldens;

use std::cmp::Ordering;
use std::fs;
use std::path::{Path, PathBuf};

use comparison::canonical;
use goldens::{Read, emitted, get, root, sequence, stated, text};
use parallax_conformance::Adapter;
use parallax_core::{
    DomainModel, EntityMetadata, NeutralType, NullPlacement, Numeric, RelationshipMetadata,
    SortDirection, TemporalDimension, entity_named,
};
use parallax_fixture_db::provisioner;
use parallax_yaml_json::{Integer, JsonValue, Mapping, parse_json, parse_yaml};

fn stated_calls(steps: &[JsonValue]) -> JsonValue {
    JsonValue::Sequence(
        steps
            .iter()
            .enumerate()
            .map(|(index, step)| {
                let calls = get(step, "databaseCalls")
                    .cloned()
                    .unwrap_or(JsonValue::Integer(Integer::from(1)));
                JsonValue::Mapping(
                    Mapping::from_entries([
                        (
                            "at".to_owned(),
                            JsonValue::String(format!("/scenario/{index}")),
                        ),
                        ("databaseCalls".to_owned(), calls),
                    ])
                    .unwrap(),
                )
            })
            .collect(),
    )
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

fn ordered_roots(read: &JsonValue) -> bool {
    get(read, "stream").is_some() || get(read, "page").is_some()
}

/// Relationship lists compare as multisets. Independently, the published
/// children must follow the declared keys, with residual ties free.
fn child_order(
    relationship: RelationshipMetadata<'_>,
    left: &JsonValue,
    right: &JsonValue,
) -> Option<Ordering> {
    for term in relationship.order_by() {
        let key = term.attribute().name();
        let (a, b) = (get(left, key)?, get(right, key)?);
        let order = match (a, b) {
            _ if a == b => continue,
            (JsonValue::Null, _) | (_, JsonValue::Null) => {
                let first = term.nulls() == NullPlacement::NullsFirst;
                return Some(if matches!(a, JsonValue::Null) == first {
                    Ordering::Less
                } else {
                    Ordering::Greater
                });
            }
            (JsonValue::String(a), JsonValue::String(b))
                if matches!(term.attribute().neutral_type(), NeutralType::Numeric(_)) =>
            {
                a.parse::<Numeric>().ok()?.cmp(&b.parse().ok()?)
            }
            (JsonValue::String(a), JsonValue::String(b)) => a.cmp(b),
            (JsonValue::Bool(a), JsonValue::Bool(b)) => a.cmp(b),
            _ => a.numeric_cmp(b)?,
        };
        if order != Ordering::Equal {
            return Some(if term.direction() == SortDirection::Descending {
                order.reverse()
            } else {
                order
            });
        }
    }
    Some(Ordering::Equal)
}

#[derive(Clone, Copy)]
enum Graph {
    Stated,
    Published,
}

impl Graph {
    fn nodes(
        self,
        entity: EntityMetadata<'_>,
        nodes: &[JsonValue],
        ordered: bool,
    ) -> Option<Vec<JsonValue>> {
        let mut nodes: Vec<_> = nodes
            .iter()
            .map(|value| self.node(entity, value))
            .collect::<Option<_>>()?;
        if !ordered {
            nodes.sort_by_cached_key(|node| format!("{node:?}"));
        }
        Some(nodes)
    }

    fn node(self, entity: EntityMetadata<'_>, value: &JsonValue) -> Option<JsonValue> {
        let JsonValue::Mapping(fields) = value else {
            return Some(canonical(value));
        };
        let entity = match fields.get("_type") {
            Some(JsonValue::String(name)) => entity
                .concretes()
                .find(|concrete| concrete.identity().to_string() == *name)?,
            _ => entity,
        };
        let entries = fields
            .iter()
            .map(|(name, value)| {
                let key = name.split_once('[').map_or(name, |(base, _)| base);
                let value = match entity.relationship(key) {
                    Some(relationship) => self.related(relationship, value)?,
                    None => canonical(value),
                };
                Some((name.to_owned(), value))
            })
            .collect::<Option<Vec<_>>>()?;
        Some(canonical(&JsonValue::Mapping(
            Mapping::from_entries(entries).unwrap(),
        )))
    }

    fn related(
        self,
        relationship: RelationshipMetadata<'_>,
        value: &JsonValue,
    ) -> Option<JsonValue> {
        let JsonValue::Sequence(children) = value else {
            return self.node(relationship.target(), value);
        };
        if matches!(self, Self::Published)
            && !children
                .is_sorted_by(|a, b| child_order(relationship, a, b).is_some_and(Ordering::is_le))
        {
            return None;
        }
        self.nodes(relationship.target(), children, false)
            .map(JsonValue::Sequence)
    }
}

fn same_graph(
    target: EntityMetadata<'_>,
    read: &JsonValue,
    observed: Option<&JsonValue>,
    stated: &JsonValue,
) -> bool {
    let roots = |side: Graph, value: &JsonValue| {
        let JsonValue::Mapping(graph) = value else {
            return None;
        };
        let JsonValue::Sequence(nodes) = graph.get(target.identity().name())? else {
            return None;
        };
        if graph.iter().len() != 1 {
            return None;
        }
        side.nodes(target, nodes, ordered_roots(read))
    };
    let expected = roots(Graph::Stated, stated);
    expected.is_some() && observed.and_then(|graph| roots(Graph::Published, graph)) == expected
}

/// Whether a read of a target observed the graph or graphs a case states.
type Graphs = fn(EntityMetadata<'_>, &JsonValue, Option<&JsonValue>, &JsonValue) -> bool;

/// Whether a milestone-set read observed each `{pin, graph}` entry `stated`
/// states, in its order: the same pin, the same graph as a whole read or a
/// window compares one, and every observed root of the entry standing at
/// its pin, its start on each declared dimension the pin's instant there.
fn same_graphs(
    target: EntityMetadata<'_>,
    read: &JsonValue,
    observed: Option<&JsonValue>,
    stated: &JsonValue,
) -> bool {
    let (JsonValue::Sequence(stated), Some(JsonValue::Sequence(observed))) = (stated, observed)
    else {
        return false;
    };
    stated.len() == observed.len()
        && stated.iter().zip(observed).all(|(stated, observed)| {
            let pin = get(observed, "pin");
            pin.is_some()
                && pin.map(canonical) == get(stated, "pin").map(canonical)
                && get(stated, "graph")
                    .is_some_and(|graph| same_graph(target, read, get(observed, "graph"), graph))
                && stands_at(target, pin, get(observed, "graph"))
        })
}

/// Whether every root of `graph` holds the instant `pin` states for each
/// dimension `target` declares in that dimension's start, and `pin` states
/// no other dimension.
fn stands_at(
    target: EntityMetadata<'_>,
    pin: Option<&JsonValue>,
    graph: Option<&JsonValue>,
) -> bool {
    let (Some(JsonValue::Mapping(pin)), Some(graph)) = (pin, graph) else {
        return false;
    };
    let Some(JsonValue::Sequence(roots)) = get(graph, target.identity().name()) else {
        return false;
    };
    let starts: Vec<_> = target
        .as_of_axes()
        .map(|axis| {
            let spelling = match axis.dimension() {
                TemporalDimension::ValidTime => "valid-time",
                TemporalDimension::TransactionTime => "transaction-time",
            };
            (pin.get(spelling), axis.start().name())
        })
        .collect();
    pin.iter().len() == starts.len()
        && roots.iter().all(|root| {
            starts
                .iter()
                .all(|(instant, start)| instant.is_some() && get(root, start) == *instant)
        })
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

/// Each find and each mutate stating rows owns one entry, in step order.
fn same_step_rows(steps: &[JsonValue], observed: Option<&JsonValue>) -> bool {
    let mut entries = sequence(observed).iter();
    let mut owners = steps
        .iter()
        .enumerate()
        .filter(|(_, step)| match get(step, "action") {
            None => get(step, "objectQuery").is_some(),
            Some(action) => text(Some(action)) == "mutate" && get(step, "expectRows").is_some(),
        });
    owners.all(|(index, step)| {
        let Some(entry) = entries.next() else {
            return false;
        };
        if text(get(entry, "at")) != format!("/scenario/{index}") {
            return false;
        }
        let Some(expected) = get(step, "expectRows") else {
            return true;
        };
        let actual = get(entry, "rows");
        if ordered_roots(step) {
            actual.map(canonical) == Some(canonical(expected))
        } else {
            rows(actual) == rows(Some(expected))
        }
    }) && entries.next().is_none()
}

/// Only child levels gather unordered key sets. Each stream page starts
/// another root under the same pointer, distinguished by its page bound.
/// A document bind compares by its members, whatever order it spells them
/// in (`m-case-format`).
fn normalize_child_binds(statements: Vec<Read>) -> Vec<Read> {
    let mut previous: Option<String> = None;
    statements
        .into_iter()
        .map(|(pointer, purpose, sql, binds)| {
            let child = pointer.ends_with("objectQuery")
                && previous.as_ref() == Some(&pointer)
                && !sql
                    .strip_suffix(" for share of t0")
                    .unwrap_or(&sql)
                    .ends_with(" limit ?");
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
            (pointer, purpose, sql, canonical(&binds))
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
    for navigation in text(get(&steps[index], "path"))
        .split('.')
        .filter(|navigation| !navigation.is_empty())
    {
        entity = entity.relationship(navigation).unwrap().target();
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
                text(get(observed, "at")) == format!("/scenario/{index}")
                    && same_graph(entity, &steps[*index], get(observed, "graph"), stated)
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
            .key_fields()
            .map(|field| entity.field(field).column().to_owned())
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
    let model = model(path, case);
    let steps = sequence(get(case, "when").and_then(|when| get(when, "scenario")));
    let state_graded = text(get(case, "grading")) == "state";
    vec![
        (
            if state_graded {
                observed("stepDatabaseCalls").is_none()
            } else {
                observed("stepDatabaseCalls").map(canonical)
                    == Some(canonical(&stated_calls(steps)))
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
            same_step_rows(steps, observed("stepRows")),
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
            comparison::refused(&then, observations, get(envelope, "emissions")),
            &format!("rejection: observed {observations:?}, stated {then:?}"),
        );
        return found;
    }
    let emitted = normalize_child_binds(emitted(envelope));
    let stated = normalize_child_binds(stated(case, &then));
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
    let graded: [(&str, Graphs); 2] = [("graph", same_graph), ("graphs", same_graphs)];
    for (key, agrees) in graded {
        if let Some(stated) = get(&then, key) {
            let model = model(path, case);
            let read = get(case, "when").unwrap();
            let target = text(get(read, "objectQuery").and_then(|query| get(query, "target")));
            let target = entity_named(&model, target).unwrap_or_else(|error| {
                panic!("{}: its target is refused: {error}", path.display())
            });
            check(
                agrees(target, read, observed(key), stated),
                &format!("{key}: observed {:?}", observed(key)),
            );
        }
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

fn cases_starting_with(prefix: &str) -> impl Iterator<Item = PathBuf> {
    claim::cases(&root()).into_iter().filter(move |path| {
        path.file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with(prefix)
    })
}

#[test]
fn every_claimed_case_runs_as_it_states() {
    check_claimed_runs("");
}

#[test]
fn each_write_sequence_entry_takes_keys_only_from_blocks_it_reserved() {
    check_claimed_runs("m-pk-gen-026-");
}

fn check_claimed_runs(prefix: &str) {
    let root = root();
    let adapter = Adapter::load(&root)
        .unwrap()
        .with_provisioner(provisioner());
    let capabilities = claim::capabilities(&adapter);
    let mut graded = 0;
    let failures: Vec<String> = cases_starting_with(prefix)
        .filter_map(|path| {
            let case = parse_yaml(&fs::read_to_string(&path).unwrap()).unwrap();
            claim::claims(&capabilities, "run", "postgres", &case).then_some((path, case))
        })
        .filter_map(|(path, case)| {
            let path = &path;
            graded += 1;
            let envelope = parse_json(&adapter.run(path, "pg-full").unwrap().to_json()).unwrap();
            let name = path.file_stem().unwrap().to_string_lossy().into_owned();
            let on_api_lane = text(get(&case, "lane")) == "api-conformance";
            let choreographed = get(&case, "when")
                .and_then(|when| get(when, "concurrency"))
                .is_some();
            let dispatched = |lane| goldens::dispatched(&envelope, "run", lane);
            match (text(get(&envelope, "status")), on_api_lane, choreographed) {
                ("error", true, _) if dispatched("api-conformance") => None,
                ("error", false, true) if dispatched("when.concurrency") => {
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
                ("ok", false, false) => {
                    let found = disagreements(path, &case, &envelope);
                    (!found.is_empty()).then(|| format!("{name}: {}", found.join("; ")))
                }
                (status, ..) => Some(format!(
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

/// What the candidate claim adds to the committed one: the modules and
/// feature tag shared-document storage needs.
const LAYOUT_CANDIDATE: [&str; 4] = [
    "m-document-codec",
    "m-storage-layout",
    "m-value-object",
    "document-layout",
];

/// The committed binding page with `claimed` struck from its manifest's
/// unclaimed list.
fn candidate_page(root: &Path, claimed: &[&str]) -> String {
    let page = fs::read_to_string(root.join("languages/rust/spec/rust.md")).unwrap();
    claimed.iter().fold(page, |page, claimed| {
        let quoted = format!("\"{claimed}\"");
        let struck = [
            format!("{quoted}, "),
            format!(", {quoted}"),
            format!("{quoted},"),
        ]
        .into_iter()
        .find(|spelling| page.contains(spelling.as_str()))
        .unwrap_or_else(|| panic!("the manifest leaves {claimed} unclaimed nowhere"));
        page.replacen(&struck, "", 1)
    })
}

/// The withheld cases the candidate claim adds, each graded as the run
/// sweep grades a claimed case: fixtures and corruption written through
/// the setup model's placement, table state read back through it, and each
/// classified root's issues with their member and Object Key.
#[test]
fn the_layout_candidate_runs_its_withheld_cases_as_they_state() {
    let root = root();
    let committed = claim::capabilities(&Adapter::load(&root).unwrap());
    let adapter = Adapter::candidate(&root, &candidate_page(&root, &LAYOUT_CANDIDATE))
        .unwrap()
        .with_provisioner(provisioner());
    let candidate = claim::capabilities(&adapter);
    let failures: Vec<String> = LAYOUT_CASES
        .iter()
        .filter_map(|name| {
            let path = root.join(format!("core/compatibility/cases/{name}.yaml"));
            let case = parse_yaml(&fs::read_to_string(&path).unwrap()).unwrap();
            assert!(
                !claim::claims(&committed, "run", "postgres", &case)
                    && claim::claims(&candidate, "run", "postgres", &case),
                "{name} is withheld by the committed claim alone"
            );
            let envelope = parse_json(&adapter.run(&path, "pg-full").unwrap().to_json()).unwrap();
            let found = match text(get(&envelope, "status")) {
                "ok" => disagreements(&path, &case, &envelope),
                status => vec![format!(
                    "{status} {:?}",
                    sequence(get(&envelope, "diagnostics"))
                        .first()
                        .and_then(|diagnostic| get(diagnostic, "message"))
                )],
            };
            (!found.is_empty()).then(|| format!("{name}: {}", found.join("; ")))
        })
        .collect();
    assert!(
        failures.is_empty(),
        "{} cases disagree:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// The cases [`the_layout_candidate_runs_its_withheld_cases_as_they_state`]
/// grades.
const LAYOUT_CASES: [&str; 146] = [
    "m-concurrency-054-document-layout-tph-partitioned",
    "m-concurrency-070-optimistic-document-tph-partitioned",
    "m-database-binding-018-document-layout-eager-read-in-a-namespace-schema",
    "m-database-binding-019-document-layout-streamed-read-in-a-namespace-schema",
    "m-document-codec-003-nested-eq-boolean-cast",
    "m-document-codec-004-nested-gt-int-cast",
    "m-document-codec-005-nested-gt-float32-cast",
    "m-document-codec-006-nested-gt-decimal-cast",
    "m-document-codec-007-nested-eq-decimal-exact",
    "m-document-codec-008-nested-gt-date-text",
    "m-document-codec-009-nested-eq-uuid-canonical",
    "m-document-codec-010-nested-eq-bytes-hex",
    "m-document-codec-011-nested-eq-timestamp-utc",
    "m-document-codec-012-nested-eq-time-iso",
    "m-document-codec-013-nested-exists-non-string-candidate",
    "m-inheritance-123-document-layout-tph-broad-read",
    "m-inheritance-124-document-layout-tph-sibling-path-reuse",
    "m-inheritance-125-document-layout-tph-partial-applicability",
    "m-inheritance-126-document-layout-tpcs-union-read",
    "m-inheritance-127-document-layout-tpcs-nested-narrow-predicate",
    "m-inheritance-128-document-layout-tpcs-write",
    "m-inheritance-136-tpcs-union-vo-projection",
    "m-inheritance-137-tpcs-union-vo-placeholder",
    "m-inheritance-139-scalar-collection-tph-read-layout-twin-columns",
    "m-inheritance-152-partial-tph-document-protected-filter-excludes-unknown-tag",
    "m-inheritance-153-partial-tph-document-protected-filter-include-unknown-tag",
    "m-navigate-025-document-layout-hop",
    "m-predicate-040-rejected-nested-between-bounds-inverted",
    "m-predicate-043-rejected-nested-string-predicate-date-member",
    "m-predicate-044-rejected-element-nested-string-predicate-date-member",
    "m-predicate-053-rejected-nested-scalar-collection-comparison",
    "m-predicate-054-rejected-path-crosses-many-value-object",
    "m-predicate-059-scalar-any-element-equality",
    "m-predicate-060-scalar-any-bare-occupancy",
    "m-predicate-061-scalar-none-bare-emptiness",
    "m-predicate-062-scalar-separate-quantifiers",
    "m-predicate-063-scalar-same-element-conjunction",
    "m-predicate-064-scalar-element-range",
    "m-predicate-065-scalar-all-empty-is-true",
    "m-predicate-066-scalar-none-filtered",
    "m-predicate-067-scalar-element-negation",
    "m-predicate-068-scalar-quantifier-negation",
    "m-predicate-069-recursive-value-object-scalar-quantifiers",
    "m-predicate-070-scalar-element-string-match",
    "m-predicate-071-scalar-element-membership",
    "m-predicate-072-scalar-decimal-and-boolean-elements",
    "m-predicate-073-value-object-all",
    "m-predicate-074-collection-through-single-value-object",
    "m-predicate-080-quantifier-through-to-one",
    "m-predicate-081-bare-none-through-to-one",
    "m-predicate-082-relationship-all",
    "m-predicate-096-scalar-element-every-type-layout-twin-columns",
    "m-predicate-097-scalar-element-every-type-layout-twin-document",
    "m-predicate-098-single-value-object-presence",
    "m-predicate-099-single-value-object-absence",
    "m-predicate-102-relationship-match-tests-the-complete-operand",
    "m-predicate-107-rejected-matching-a-value-object",
    "m-predicate-119-independent-quantifiers-through-to-one",
    "m-predicate-120-same-element-quantifier-through-to-one",
    "m-predicate-121-strict-all-through-to-one-over-stored-carriers",
    "m-predicate-123-occupancy-beside-presence-through-to-one",
    "m-predicate-124-value-object-numeric-quantifier-through-to-one",
    "m-predicate-125-value-object-text-quantifier-through-to-one",
    "m-predicate-131-element-not-in-an-empty-list-keeps-valued-elements",
    "m-read-delivery-013-a-page-orders-by-document-members-before-its-window",
    "m-read-delivery-014-a-partitioned-page-windows-its-wrapped-union",
    "m-read-delivery-015-a-locking-partitioned-page-joins-its-candidate-window-back-to-the-base-row",
    "m-read-delivery-016-a-page-over-concrete-tables-windows-their-union",
    "m-snapshot-read-035-stream-order-document-resident",
    "m-snapshot-read-038-stream-order-date-coordinate",
    "m-snapshot-read-039-stream-order-time-coordinate",
    "m-snapshot-read-040-stream-order-decimal-coordinate",
    "m-snapshot-read-041-stream-order-bytes-coordinate",
    "m-snapshot-read-042-stream-order-uuid-coordinate",
    "m-snapshot-read-043-stream-order-timestamp-coordinate",
    "m-snapshot-read-044-stream-order-float32-coordinate",
    "m-snapshot-read-045-stream-order-float64-coordinate",
    "m-snapshot-read-047-stream-corrupt-sort-key-coordinate",
    "m-snapshot-read-048-stream-corrupt-cast-coordinate",
    "m-storage-layout-018-document-layout-instance-form-read",
    "m-storage-layout-020-document-layout-path-predicate-ordering",
    "m-storage-layout-021-document-layout-missing-versus-json-null",
    "m-storage-layout-025-valid-read-layout-twin-columns",
    "m-storage-layout-026-valid-read-layout-twin-document",
    "m-storage-layout-027-classified-read-layout-twin-columns",
    "m-storage-layout-028-classified-read-layout-twin-document",
    "m-storage-layout-035-scalar-collection-read-layout-twin-columns",
    "m-storage-layout-036-scalar-collection-read-layout-twin-document",
    "m-storage-layout-039-scalar-collection-classified-read-layout-twin-columns",
    "m-storage-layout-040-scalar-collection-classified-read-layout-twin-document",
    "m-unit-work-074-transaction-time-only-target-amendments-share-a-read-layout-twin-columns",
    "m-unit-work-075-transaction-time-only-target-amendments-share-a-read-layout-twin-document",
    "m-unit-work-076-locking-transaction-time-only-target-amendments-group-at-the-flush-layout-twin-columns",
    "m-unit-work-077-locking-transaction-time-only-target-amendments-group-at-the-flush-layout-twin-document",
    "m-unit-work-080-each-temporal-shapes-target-writes-share-a-span-of-their-own-layout-twin-columns",
    "m-unit-work-081-each-temporal-shapes-target-writes-share-a-span-of-their-own-layout-twin-document",
    "m-unit-work-084-transaction-time-only-target-terminations-close-unread-in-one-statement-layout-twin-columns",
    "m-unit-work-085-transaction-time-only-target-terminations-close-unread-in-one-statement-layout-twin-document",
    "m-unit-work-086-a-stale-or-missing-start-fails-its-terminations-group-layout-twin-columns",
    "m-unit-work-087-a-stale-or-missing-start-fails-its-terminations-group-layout-twin-document",
    "m-unit-work-088-locking-transaction-time-only-target-terminations-group-at-the-flush-layout-twin-columns",
    "m-unit-work-089-locking-transaction-time-only-target-terminations-group-at-the-flush-layout-twin-document",
    "m-value-object-001-nested-eq",
    "m-value-object-002-nested-deep-eq",
    "m-value-object-004-nested-not-eq",
    "m-value-object-005-nested-null-excluded",
    "m-value-object-006-nested-in",
    "m-value-object-007-nested-is-null",
    "m-value-object-008-nested-is-not-null",
    "m-value-object-009-nested-gt-cast",
    "m-value-object-010-nested-lt-cast",
    "m-value-object-011-nested-gte-deep-cast",
    "m-value-object-012-nested-lte-deep-cast",
    "m-value-object-013-nested-is-null-collapse",
    "m-value-object-014-nested-is-not-null-deep",
    "m-value-object-015-nested-exists-nonempty",
    "m-value-object-016-nested-not-exists-empty-or-null",
    "m-value-object-017-nested-any-element-eq",
    "m-value-object-018-nested-any-element-and-different",
    "m-value-object-019-nested-exists-scoped-where",
    "m-value-object-020-nested-not-exists-scoped-where",
    "m-value-object-021-nested-any-element-scalar-collapse",
    "m-value-object-022-nested-not-exists-scoped-scalar-collapse",
    "m-value-object-024-graph-filtered-materialization",
    "m-value-object-036-rejected-quantifier-over-single-value-object",
    "m-value-object-048-nested-between-cast",
    "m-value-object-049-nested-not-in-absence",
    "m-value-object-050-nested-any-element-between",
    "m-value-object-051-nested-any-element-not-in",
    "m-value-object-052-nested-exists-scoped-between",
    "m-value-object-053-nested-exists-scoped-not-in",
    "m-value-object-054-nested-like-case-insensitive",
    "m-value-object-055-nested-contains-escape",
    "m-value-object-056-nested-any-element-like",
    "m-value-object-057-nested-any-element-not-like",
    "m-value-object-058-nested-any-element-starts-with",
    "m-value-object-059-nested-any-element-ends-with",
    "m-value-object-060-nested-any-element-contains",
    "m-value-object-061-nested-exists-scoped-like",
    "m-value-object-062-nested-exists-scoped-not-like",
    "m-value-object-063-nested-exists-scoped-starts-with",
    "m-value-object-064-nested-exists-scoped-ends-with",
    "m-value-object-065-nested-exists-scoped-contains",
    "m-value-object-068-nested-exists-scoped-repeated-path",
    "m-value-object-079-graph-absence-collapse-selects-classified-rows",
    "m-value-object-080-nested-not-in-an-empty-list-excludes-absence",
];

/// A replay of the case whose file name starts with `prefix`, reporting
/// `error` under `round` and `node` and every other stated step answering
/// cleanly.
fn replay_raising(prefix: &str, round: usize, node: &str, error: &str) -> (JsonValue, JsonValue) {
    let path = cases_starting_with(prefix).next().unwrap();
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

/// A read graded with only the root list changed in its observations.
fn agrees_on_graph(delivery: &str, stated: &str, observed: &str) -> bool {
    let case = parse_yaml(&format!(
        "model: models/orders.yaml
shape: read
when:
  objectQuery: {{target: parallax.compatibility.Order}}
  {delivery}
then:
  graph: {{Order: {stated}}}"
    ))
    .unwrap();
    let envelope = parse_yaml(&format!(
        "observations: {{databaseCalls: 1, graph: {{Order: {observed}}}}}"
    ))
    .unwrap();
    disagreements(Path::new("read"), &case, &envelope).is_empty()
}

#[test]
fn each_stream_root_keeps_its_authored_bind_order() {
    let read = |sql: &str, binds: &str| {
        (
            "/objectQuery".to_owned(),
            None,
            sql.to_owned(),
            parse_json(binds).unwrap(),
        )
    };
    let pages = |child: &str, next: &str| {
        normalize_child_binds(vec![
            read("select id from root limit ?", "[2]"),
            read("select id from child where parent = any(?)", child),
            read("select id from root where id = any(?) limit ?", next),
        ])
    };
    let stated = pages("[[1,2]]", "[[1,2],2]");
    assert_eq!(stated, pages("[[2,1]]", "[[1,2],2]"));
    assert_ne!(stated, pages("[[1,2]]", "[[2,1],2]"));
}

#[test]
fn only_pages_and_streams_require_delivery_order_for_roots_and_step_rows() {
    let roots = "[{id: 1}, {id: 2}]";
    let reversed = "[{id: 2}, {id: 1}]";
    for delivery in ["", "page: {size: 2, offset: 0}", "stream: {batchSize: 1}"] {
        let eager = delivery.is_empty();
        let step = parse_yaml(&format!(
            "model: models/orders.yaml
shape: scenario
grading: state
when:
  scenario:
    - objectQuery: {{target: parallax.compatibility.Order}}
      {delivery}
      expectRows: {roots}"
        ))
        .unwrap();
        for (observed, agrees) in [(roots, true), (reversed, eager)] {
            let envelope = parse_yaml(&format!(
                "observations: {{stepRows: [{{at: /scenario/0, rows: {observed}}}]}}"
            ))
            .unwrap();
            assert_eq!(
                agrees_on_graph(delivery, roots, observed),
                agrees,
                "{delivery}"
            );
            assert_eq!(
                disagreements(Path::new("scenario"), &step, &envelope).is_empty(),
                agrees,
                "{delivery}"
            );
        }
    }
}

#[test]
fn child_order_follows_the_relationship_even_when_the_golden_is_unordered() {
    let unordered = "[{items: [{id: 1}, {id: 2}], statuses: [{id: 3}, {id: 4}]}]";
    let ordered = "[{items: [{id: 2}, {id: 1}], statuses: [{id: 4}, {id: 3}]}]";
    assert!(agrees_on_graph("", unordered, ordered));
    assert!(!agrees_on_graph("", unordered, unordered));

    let tied = "[{itemsByShipDate: [{id: 1, shippedOn: null}, {id: 2, shippedOn: null}]}]";
    let swapped = "[{itemsByShipDate: [{id: 2, shippedOn: null}, {id: 1, shippedOn: null}]}]";
    assert!(agrees_on_graph("", tied, swapped));
    let last = "[{notesDescNullsFirst: [{resolvedOn: 2024-02-02}, {resolvedOn: null}]}]";
    let first = "[{notesDescNullsFirst: [{resolvedOn: null}, {resolvedOn: 2024-02-02}]}]";
    assert!(agrees_on_graph("", last, first));
    assert!(!agrees_on_graph("", last, last));
}

/// A history read of invoice line 1000 graded with only its observed
/// milestone graphs changed.
fn agrees_on_graphs(delivery: &str, observed: &str) -> bool {
    let case = parse_yaml(&format!(
        "model: models/invoice.yaml
shape: read
when:
  objectQuery:
    target: parallax.compatibility.InvoiceLine
    temporal: {{transaction-time: {{history: {{}}}}}}
  {delivery}
then:
  graphs: {STATED_MILESTONES}"
    ))
    .unwrap();
    let envelope = parse_yaml(&format!(
        "observations: {{databaseCalls: 1, graphs: {observed}}}"
    ))
    .unwrap();
    disagreements(Path::new("read"), &case, &envelope).is_empty()
}

const STATED_MILESTONES: &str = "[
    {pin: {transaction-time: '2024-01-01T00:00:00.000000Z'},
     graph: {InvoiceLine: [{id: 1000, invoiceId: 100, amount: '50.00',
       txStart: '2024-01-01T00:00:00.000000Z', txEnd: '2024-04-01T00:00:00.000000Z'}]}},
    {pin: {transaction-time: '2024-04-01T00:00:00.000000Z'},
     graph: {InvoiceLine: [{id: 1000, invoiceId: 100, amount: '75.00',
       txStart: '2024-04-01T00:00:00.000000Z', txEnd: infinity}]}}]";

#[test]
fn milestone_graphs_agree_only_with_their_pins_contents_and_order() {
    let early = |amount: &str| {
        format!(
            "{{pin: {{transaction-time: '2024-01-01T00:00:00.000000Z'}}, \
             graph: {{InvoiceLine: [{{id: 1000, invoiceId: 100, amount: '{amount}', \
             txStart: '2024-01-01T00:00:00.000000Z', txEnd: '2024-04-01T00:00:00.000000Z'}}]}}}}"
        )
    };
    let late = |pin: &str, start: &str| {
        format!(
            "{{pin: {{transaction-time: '{pin}'}}, \
             graph: {{InvoiceLine: [{{id: 1000, invoiceId: 100, amount: '75.00', \
             txStart: '{start}', txEnd: infinity}}]}}}}"
        )
    };
    let april = "2024-04-01T00:00:00.000000Z";
    let may = "2024-05-01T00:00:00.000000Z";
    for delivery in ["", "page: {size: 2, offset: 0}", "stream: {batchSize: 1}"] {
        let observed = |entries: &[String]| format!("[{}]", entries.join(", "));
        assert!(agrees_on_graphs(delivery, STATED_MILESTONES), "{delivery}");
        for (changed, what) in [
            (observed(&[early("50.00"), late(april, april)]), "agrees"),
            (
                observed(&[early("51.00"), late(april, april)]),
                "changed contents",
            ),
            (observed(&[early("50.00"), late(may, april)]), "changed pin"),
            (
                observed(&[early("50.00"), late(may, may)]),
                "changed pin and start",
            ),
            (observed(&[early("50.00")]), "missing pin"),
            (
                observed(&[late(april, april), early("50.00")]),
                "reordered pins",
            ),
            (observed(&[]), "no pins"),
        ] {
            assert_eq!(
                agrees_on_graphs(delivery, &changed),
                what == "agrees",
                "{what} {delivery}"
            );
        }
    }
    let unpinned = "[{pin: {transaction-time: '2024-04-01T00:00:00.000000Z'}, \
        graph: {InvoiceLine: [{id: 1000, invoiceId: 100, amount: '50.00', \
        txStart: '2024-01-01T00:00:00.000000Z', txEnd: '2024-04-01T00:00:00.000000Z'}]}}]";
    let case = parse_yaml(&format!(
        "model: models/invoice.yaml
shape: read
when:
  objectQuery:
    target: parallax.compatibility.InvoiceLine
    temporal: {{transaction-time: {{history: {{}}}}}}
then:
  graphs: {unpinned}"
    ))
    .unwrap();
    let envelope = parse_yaml(&format!(
        "observations: {{databaseCalls: 1, graphs: {unpinned}}}"
    ))
    .unwrap();
    assert!(
        !disagreements(Path::new("read"), &case, &envelope).is_empty(),
        "a root whose start is not its entry's pin disagrees even with a golden stating it"
    );
}

#[test]
fn a_rectangle_split_disagrees_with_a_golden_whose_end_or_history_differs() {
    let path = cases_starting_with("m-temporal-write-017-").next().unwrap();
    let authored = fs::read_to_string(&path).unwrap();
    let adapter = Adapter::load(root())
        .unwrap()
        .with_provisioner(provisioner());
    let envelope = parse_json(&adapter.run(&path, "pg-full").unwrap().to_json()).unwrap();
    let disagree = |authored: &str| disagreements(&path, &parse_yaml(authored).unwrap(), &envelope);
    assert_eq!(disagree(&authored), Vec::<String>::new());
    for (stated, changed, what) in [
        (
            "          - [infinity, infinity, infinity]",
            "          - [infinity, infinity, \"2025-01-01T00:00:00.000000Z\"]",
            "statements",
        ),
        (
            "          out_z: \"2024-02-15T00:00:00.000000Z\"",
            "          out_z: infinity",
            "tableState",
        ),
        (
            "          thru_z: \"2024-03-01T00:00:00.000000Z\"\n          in_z: \"2024-02-15T00:00:00.000000Z\"",
            "          thru_z: infinity\n          in_z: \"2024-02-15T00:00:00.000000Z\"",
            "tableState",
        ),
    ] {
        assert_eq!(authored.matches(stated).count(), 1, "{what}: {stated}");
        let found = disagree(&authored.replacen(stated, changed, 1));
        assert!(
            found.iter().any(|found| found.starts_with(what)),
            "{what}: {found:?}"
        );
    }
}
