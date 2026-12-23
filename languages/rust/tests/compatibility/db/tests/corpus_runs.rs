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

/// Whether every valid root of `graph` holds the instant `pin` states for
/// each dimension `target` declares in that dimension's start, and `pin`
/// states no other dimension. A classified root's null states no start.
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
            matches!(root, JsonValue::Null)
                || starts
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
    for key in ["storedDataIssues", "executionLifecycle"] {
        check(
            observed(key).map(canonical) == get(&then, key).map(canonical),
            &format!("{key}: observed {:?}", observed(key)),
        );
    }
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

/// What `case` answers when run from a corpus of its own, holding the claim,
/// the default binding and `files`, each a path under `core/compatibility` and
/// its text.
fn run_from_scratch(name: &str, files: &[(&str, &str)], case: &str) -> JsonValue {
    let scratch = std::env::temp_dir().join(format!(
        "parallax-compatibility-{name}-{}",
        std::process::id()
    ));
    let claim_and_binding = [
        "core/spec/slices.md",
        "languages/rust/spec/rust.md",
        "core/compatibility/bindings/default.yaml",
    ]
    .map(|path| {
        let text = fs::read_to_string(root().join(path)).unwrap();
        (path.to_owned(), text)
    });
    let corpus = |path: &str| format!("core/compatibility/{path}");
    let case_path = corpus(&format!("cases/{name}.yaml"));
    let files = files
        .iter()
        .map(|(path, text)| (corpus(path), (*text).to_owned()))
        .chain([(case_path.clone(), case.to_owned())]);
    for (path, text) in claim_and_binding.into_iter().chain(files) {
        let path = scratch.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    let adapter = Adapter::load(&scratch)
        .unwrap()
        .with_provisioner(provisioner());
    let envelope = adapter.run(&scratch.join(case_path), "pg-full").unwrap();
    parse_json(&envelope.to_json()).unwrap()
}

#[test]
fn a_milestone_set_read_refuses_an_invalid_root_that_decoded_no_milestone() {
    let files = [
        (
            "models/provisioning.yaml",
            "entity:
  name: Logbook
  namespace: parallax.compatibility
  table: logbook
  attributes:
    - { name: id, type: int64, primaryKey: true }
    - { name: inZ, column: in_z, type: timestamp, nullable: true }
    - { name: outZ, column: out_z, type: timestamp }
",
        ),
        (
            "fixtures/provisioning.yaml",
            "parallax.compatibility.Logbook:
  - { id: 1, inZ: null, outZ: '2024-02-01T00:00:00.000000Z' }
",
        ),
        (
            "models/reader.yaml",
            "entity:
  name: Logbook
  namespace: parallax.compatibility
  table: logbook
  temporality: transaction-time
  attributes:
    - { name: id, type: int64, primaryKey: true }
",
        ),
    ];
    let case = "model: models/reader.yaml
tags: [m-read-delivery, slice-snapshot-1]
shape: read
given:
  provisioningModel: models/provisioning.yaml
when:
  objectQuery:
    target: parallax.compatibility.Logbook
    predicate: { \"true\": {} }
    temporal: { transaction-time: { history: {} } }
then:
  graphs: []
";
    let envelope = run_from_scratch("unpinned", &files, case);
    let message = text(
        sequence(get(&envelope, "diagnostics"))
            .first()
            .and_then(|diagnostic| get(diagnostic, "message")),
    );
    assert_eq!(text(get(&envelope, "status")), "error", "{envelope:?}");
    assert!(message.contains("decoded no milestone"), "{message}");
}

/// A Locking unit observing every head at March, then amending what
/// `CORRECTIONS` names before each of its finds.
const SETTLED_COVERAGE: &str = "model: models/shared-coverage-layout-twin-columns.yaml
tags: [m-unit-work, m-temporal-write, slice-snapshot-1]
shape: scenario
compileEligibility: { mode: run-only, reason: query-result-dependent }
given: { fixtures: true }
when:
  uow: { concurrency: locking }
  scenario:
    - uow: correct
      objectQuery: &spans
        target: parallax.compatibility.CoverageSpan
        predicate: { lessThan: { path: parallax.compatibility.CoverageSpan.id, value: 3 } }
        temporal: { transaction-time: { asOf: latest }, valid-time: { asOf: '2024-03-01T00:00:00.000000Z' } }
    - uow: correct
      objectQuery: &ledgers
        target: parallax.compatibility.CoverageLedger
        predicate: { eq: { path: parallax.compatibility.CoverageLedger.id, value: 1 } }
        temporal: { transaction-time: { asOf: latest }, valid-time: { asOf: '2024-03-01T00:00:00.000000Z' } }
    - uow: correct
      write:
        - { mutation: amend, 'on': 0, entity: parallax.compatibility.CoverageSpan, row: { id: 2, label: b }, validFrom: '2024-03-01T00:00:00.000000Z', at: '2024-10-01T00:00:00.000000Z' }
    - uow: correct
      objectQuery: *spans
    - uow: correct
      write:
        - { mutation: amend, 'on': 0, entity: parallax.compatibility.CoverageSpan, row: { id: 1, amount: 150 }, validFrom: '2024-03-01T00:00:00.000000Z', at: '2024-10-01T00:00:00.000000Z' }
        - { mutation: amend, 'on': 1, entity: parallax.compatibility.CoverageLedger, row: { id: 1, label: l }, validFrom: '2024-03-01T00:00:00.000000Z', at: '2024-10-01T00:00:00.000000Z' }
    - uow: correct
      objectQuery: *ledgers
then: {}
";

#[test]
fn coverage_a_flush_reads_last_or_without_dml_is_the_flushs_and_not_the_finds() {
    let twin = "shared-coverage-layout-twin-columns.yaml";
    let files = ["models", "fixtures"].map(|folder| {
        let path = format!("{folder}/{twin}");
        let text = fs::read_to_string(root().join("core/compatibility").join(&path)).unwrap();
        (path, text)
    });
    let files = files
        .each_ref()
        .map(|(path, text)| (path.as_str(), text.as_str()));
    let envelope = run_from_scratch("settled-coverage", &files, SETTLED_COVERAGE);
    let emitted: Vec<(&str, &str)> = sequence(get(&envelope, "emissions"))
        .iter()
        .map(|emission| {
            let sql = text(get(emission, "sql"));
            let pointer = text(get(emission, "casePointer"));
            (pointer, sql.split(' ').next().unwrap())
        })
        .collect();
    assert_eq!(
        emitted,
        [
            ("/scenario/0/objectQuery", "select"),
            ("/scenario/1/objectQuery", "select"),
            ("/scenario/3/objectQuery", "select"),
            ("/scenario/5/flush", "update"),
            ("/scenario/5/flush", "insert"),
            ("/scenario/5/objectQuery", "select"),
        ],
        "{envelope:?}"
    );
    let calls: Vec<_> = sequence(
        get(&envelope, "observations").and_then(|observed| get(observed, "stepDatabaseCalls")),
    )
    .iter()
    .map(|step| get(step, "databaseCalls").cloned().unwrap())
    .collect();
    assert_eq!(
        calls,
        [1, 1, 0, 2, 0, 5].map(|calls| JsonValue::Integer(Integer::from(calls)))
    );
}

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
fn a_classified_milestone_agrees_only_as_null_at_its_own_pin() {
    let entry = |pin: &str, root: &str| {
        format!("{{pin: {{transaction-time: '{pin}'}}, graph: {{InvoiceLine: [{root}]}}}}")
    };
    let january = "2024-01-01T00:00:00.000000Z";
    let april = "2024-04-01T00:00:00.000000Z";
    let valid = |start: &str, end: &str| {
        format!("{{id: 1000, invoiceId: 100, amount: '75.00', txStart: '{start}', txEnd: {end}}}")
    };
    let graphs = |entries: &[String]| format!("[{}]", entries.join(", "));
    let stated = graphs(&[
        entry(january, "null"),
        entry(april, &valid(april, "infinity")),
    ]);
    let agrees = |observed: &str| {
        let case = parse_yaml(&format!(
            "model: models/invoice.yaml
shape: read
when:
  objectQuery:
    target: parallax.compatibility.InvoiceLine
    temporal: {{transaction-time: {{history: {{}}}}}}
then:
  graphs: {stated}"
        ))
        .unwrap();
        let envelope = parse_yaml(&format!(
            "observations: {{databaseCalls: 1, graphs: {observed}}}"
        ))
        .unwrap();
        disagreements(Path::new("read"), &case, &envelope).is_empty()
    };
    assert!(agrees(&stated));
    for (observed, what) in [
        (
            graphs(&[
                entry(january, &valid(january, &format!("'{april}'"))),
                entry(april, &valid(april, "infinity")),
            ]),
            "a valid root in the null's place",
        ),
        (
            graphs(&[
                entry(april, "null"),
                entry(january, &valid(april, "infinity")),
            ]),
            "the null under another pin",
        ),
        (
            graphs(&[entry(april, &valid(april, "infinity"))]),
            "no entry for the null",
        ),
    ] {
        assert!(!agrees(&observed), "{what}");
    }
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

#[test]
fn a_run_agrees_only_with_the_lifecycle_it_observed_and_must_report_one_stated() {
    let path = cases_starting_with("m-execution-lifecycle-001-")
        .next()
        .unwrap();
    let authored = fs::read_to_string(&path).unwrap();
    let adapter = Adapter::load(root())
        .unwrap()
        .with_provisioner(provisioner());
    let answered = adapter.run(&path, "pg-full").unwrap().to_json();
    let disagree = |authored: &str, answered: &str| {
        disagreements(
            &path,
            &parse_yaml(authored).unwrap(),
            &parse_json(answered).unwrap(),
        )
    };
    let once = |text: &str, stated: &str, changed: &str| {
        assert_eq!(text.matches(stated).count(), 1, "{stated} in {text}");
        text.replacen(stated, changed, 1)
    };
    let key = "\"executionLifecycle\"";
    let unreported = once(&answered, key, "\"unreported\"");
    let unstated = once(&authored, "executionLifecycle:", "unstated:");
    assert_eq!(disagree(&authored, &answered), Vec::<String>::new());
    assert_eq!(disagree(&unstated, &unreported), Vec::<String>::new());
    let wrong = [
        ("returnedRows: 1", "returnedRows: 2"),
        (
            "activity: 3\n            parent: 1\n            databaseCallStarted",
            "activity: 3\n            parent: 2\n            databaseCallStarted",
        ),
        ("statement: 0", "kindred: 0"),
        ("edition: account", "edition: static-1"),
        ("policy: writer-only", "policy: reader-only"),
    ]
    .map(|(stated, changed)| (once(&authored, stated, changed), answered.clone()));
    for (authored, answered) in wrong
        .into_iter()
        .chain([(authored.clone(), unreported), (unstated, answered.clone())])
    {
        let found = disagree(&authored, &answered);
        let [only] = &found[..] else {
            panic!("{found:?}");
        };
        assert!(only.starts_with("executionLifecycle"), "{only}");
    }
}
