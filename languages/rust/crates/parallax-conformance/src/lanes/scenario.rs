//! A scenario: its steps in authored order, each `uow` group one held
//! transaction on a task of its own, and every other step its own boundary.
//! An action reaches no database: a `mutate` edits the row its source read
//! published, and an `access` walks the Wire graph that read retained.

use std::collections::BTreeMap;
use std::sync::Arc;

use parallax::{
    Cardinality, DomainModel, EntityMetadata, Inserted, Node, Readable, RelationshipKind,
    RelationshipMetadata, ScopedDatabase, TxnContext, Value, Wire, WireDraft, WireQuery,
};
use parallax_yaml_json::{JsonValue, to_value};
use tokio::sync::{Mutex, mpsc, oneshot};

use super::writes::{self, Mutation};
use super::{Context, Delivery, Emission, Failure, Ran, count, object};
use crate::corpus::{self, Unassembled};

/// One submission a write step makes, owned so a group's task can carry it.
#[derive(Clone)]
struct Write {
    mutation: Mutation,
    entity: String,
    key: String,
    row: Vec<(String, Value)>,
    on: Option<On>,
}

impl Write {
    fn key_value(&self) -> Option<&Value> {
        self.row
            .iter()
            .find(|(name, _)| *name == self.key)
            .map(|(_, value)| value)
    }
}

/// The evidence a submission's `on` names (`m-case-format` *Settling against
/// a grouped find*).
#[derive(Clone)]
enum On {
    /// The index of a find step of the submission's group.
    Find(usize),
    /// The pointer of an insert submission of the submission's group.
    Insert(String),
}

/// What a step asks of its transaction.
enum Command {
    Find(String, Box<WireQuery>, Delivery),
    Write(Vec<Write>),
}

/// What a step published: the roots a find, page or stream delivered.
type Published = Option<Vec<Node<Wire>>>;

/// A step a group's task runs, and where it answers.
struct Request {
    step: usize,
    command: Command,
    last: bool,
    reply: oneshot::Sender<Result<Published, String>>,
}

/// How a group's transaction ended other than by committing.
enum Unfinished {
    Failed,
    RolledBack(
        oneshot::Sender<Result<Published, String>>,
        Result<Published, String>,
    ),
}

impl From<parallax::Error> for Unfinished {
    fn from(_: parallax::Error) -> Self {
        Self::Failed
    }
}

/// A group's held transaction, and the fate its task reports once it ends.
struct Group {
    requests: mpsc::UnboundedSender<Request>,
    fate: tokio::task::JoinHandle<&'static str>,
}

pub(super) async fn run(context: &Context<'_>) -> Result<Ran, Failure> {
    let Some(JsonValue::Sequence(steps)) = context.case.when().get("scenario") else {
        return Err(Failure::Case("the case authors no scenario".to_owned()));
    };
    let labels: Vec<Option<String>> = steps.iter().map(label).collect();
    let mut groups: BTreeMap<String, Group> = BTreeMap::new();
    let mut emissions = Vec::new();
    let mut step_rows = Vec::new();
    let mut step_calls = Vec::new();
    let mut step_graphs = Vec::new();
    let mut published: Vec<Published> = Vec::new();
    // The read step whose roots each step's value is: a read's own, and the
    // one an action's `on` names, through any action it names in turn.
    let mut denotes: Vec<Option<usize>> = Vec::new();
    for (index, step) in steps.iter().enumerate() {
        let JsonValue::Mapping(fields) = step else {
            return Err(Failure::Case(format!("step {index} is not a mapping")));
        };
        let mark = context.ledger.mark();
        let source = on(fields).and_then(|on| denotes.get(on).copied().flatten());
        let (command, accessed) = match fields.get("action") {
            None => (command(context, index, fields)?, None),
            Some(action) => (
                None,
                act(context, (index, action), steps, source, &published)?,
            ),
        };
        let outcome: Published = match (command, &labels[index]) {
            (None, _) => None,
            (Some(command), None) => {
                let rollback = matches!(fields.get("rollback"), Some(JsonValue::Bool(true)));
                alone(context, index, command, rollback).await?
            }
            (Some(command), Some(label)) => {
                let last = labels[index + 1..]
                    .iter()
                    .all(|later| later.as_deref() != Some(label));
                let group = groups.entry(label.clone()).or_insert_with(|| {
                    held(
                        context.scoped.clone(),
                        context.model.clone(),
                        rolled_back(context, label),
                    )
                });
                let (reply, answer) = oneshot::channel();
                group
                    .requests
                    .send(Request {
                        step: index,
                        command,
                        last,
                        reply,
                    })
                    .map_err(|_| format!("the {label} unit ended before step {index}"))?;
                answer
                    .await
                    .map_err(|_| format!("the {label} unit ended during step {index}"))??
            }
        };
        let calls = context.ledger.since(mark);
        emissions.extend(step_emissions(index, fields, &calls));
        step_calls.push(object([
            ("at", JsonValue::String(format!("/scenario/{index}"))),
            ("databaseCalls", count(calls.len())),
        ]));
        let (rows, graph) = observed(context, fields, outcome.as_ref(), accessed)?;
        let at = || JsonValue::String(format!("/scenario/{index}"));
        step_rows.extend(rows.map(|rows| object([("at", at()), ("rows", rows)])));
        step_graphs.extend(graph.map(|graph| object([("at", at()), ("graph", graph)])));
        denotes.push(match fields.get("action") {
            Some(_) => source,
            None => outcome.is_some().then_some(index),
        });
        published.push(outcome);
    }
    let units = fates(groups).await?;
    let calls = context.ledger.mark();
    let table_state = context.table_state().await?;
    let observations = [
        ("databaseCalls", count(calls)),
        ("stepDatabaseCalls", JsonValue::Sequence(step_calls)),
        ("stepRows", JsonValue::Sequence(step_rows)),
    ]
    .into_iter()
    .chain((!step_graphs.is_empty()).then_some(("stepGraphs", JsonValue::Sequence(step_graphs))))
    .chain((!units.is_empty()).then(|| ("units", object(units))))
    .chain(table_state.map(|state| ("tableState", state)))
    .collect();
    Ok(Ran {
        emissions,
        observations,
    })
}

/// The fate each group's task reports once its unit ends, by label.
async fn fates(groups: BTreeMap<String, Group>) -> Result<Vec<(String, JsonValue)>, Failure> {
    let mut units = Vec::new();
    for (label, group) in groups {
        drop(group.requests);
        let fate = group
            .fate
            .await
            .map_err(|error| format!("the {label} unit's task failed: {error}"))?;
        units.push((
            label,
            object([("outcome", JsonValue::String(fate.to_owned()))]),
        ));
    }
    Ok(units)
}

/// Runs the action `action` of step `index`, which names the read step
/// `source` through its `on`: the contents an `access` reaches, and none
/// for a `mutate`.
fn act(
    context: &Context<'_>,
    (index, action): (usize, &JsonValue),
    steps: &[JsonValue],
    source: Option<usize>,
    published: &[Published],
) -> Result<Option<JsonValue>, Failure> {
    let JsonValue::Mapping(fields) = &steps[index] else {
        return Err(Failure::Case(format!("step {index} is not a mapping")));
    };
    match action {
        JsonValue::String(action) if action == "mutate" => {
            mutate(fields, read(source, published), context.offline())?;
            Ok(None)
        }
        JsonValue::String(action) if action == "access" => {
            let source = source.ok_or_else(|| format!("step {index} accesses no read"))?;
            let reached = access(
                context,
                fields,
                &steps[source],
                read(Some(source), published),
            )?;
            Ok(Some(reached))
        }
        _ => Err(Failure::Case(format!(
            "Rust runs no step like step {index}"
        ))),
    }
}

/// What a step observed: the rows a read step published, and the graph a
/// step declaring `expectGraph` observed, a read step's own or the
/// contents `accessed` an access reached.
fn observed(
    context: &Context<'_>,
    fields: &parallax_yaml_json::Mapping,
    outcome: Option<&Vec<Node<Wire>>>,
    accessed: Option<JsonValue>,
) -> Result<(Option<JsonValue>, Option<JsonValue>), Unassembled> {
    let graphed = fields.get("expectGraph").is_some();
    match (outcome, fields.get("objectQuery")) {
        (Some(roots), Some(query)) => {
            let target = target(query);
            let graph = graphed
                .then(|| context.graph(target, roots.iter().cloned()))
                .transpose()?;
            Ok((Some(context.rows(target, roots.iter().cloned())?), graph))
        }
        _ => Ok((None, accessed.filter(|_| graphed))),
    }
}

/// A step's `uow` label, where it names one.
fn label(step: &JsonValue) -> Option<String> {
    match step {
        JsonValue::Mapping(step) => match step.get("uow") {
            Some(JsonValue::String(label)) => Some(label.clone()),
            _ => None,
        },
        _ => None,
    }
}

/// Whether the case states the group `label` rolled back.
fn rolled_back(context: &Context<'_>, label: &str) -> bool {
    let unit = match context.case.then().get("units") {
        Some(JsonValue::Mapping(units)) => units.get(label),
        _ => None,
    };
    matches!(
        unit.and_then(|unit| match unit {
            JsonValue::Mapping(unit) => unit.get("outcome"),
            _ => None,
        }),
        Some(JsonValue::String(outcome)) if outcome == "rolledBack"
    )
}

/// What the read or write step `index` asks of its transaction.
fn command(
    context: &Context<'_>,
    index: usize,
    fields: &parallax_yaml_json::Mapping,
) -> Result<Option<Command>, Failure> {
    match (fields.get("objectQuery"), fields.get("write")) {
        (Some(query), None) => {
            let (target, query) = super::query(query)?;
            Ok(Some(Command::Find(
                target,
                Box::new(query),
                Delivery::of(fields)?,
            )))
        }
        (None, Some(JsonValue::Sequence(entries))) => Ok(Some(Command::Write(
            entries
                .iter()
                .map(|entry| write(context, entry))
                .collect::<Result<_, _>>()?,
        ))),
        _ => Err(Failure::Case(format!(
            "Rust runs no step like step {index}"
        ))),
    }
}

/// The target an Object Query document names.
fn target(query: &JsonValue) -> &str {
    match query {
        JsonValue::Mapping(query) => match query.get("target") {
            Some(JsonValue::String(target)) => target,
            _ => "",
        },
        _ => "",
    }
}

/// The step an action's `on` names.
fn on(fields: &parallax_yaml_json::Mapping) -> Option<usize> {
    match fields.get("on") {
        Some(JsonValue::Integer(on)) => on.as_i64().and_then(|on| usize::try_from(on).ok()),
        _ => None,
    }
}

/// What the read step `source` published, where it names one that did.
fn read(source: Option<usize>, published: &[Published]) -> Option<&[Node<Wire>]> {
    source
        .and_then(|source| published.get(source))
        .and_then(Option::as_deref)
}

/// The statements step `index` presented, under the pointer each golden is
/// authored at: a find's read and the Flush before it, and a write's DML,
/// less the reads that resolve its sources.
fn step_emissions<'s>(
    index: usize,
    fields: &parallax_yaml_json::Mapping,
    calls: &'s [parallax_core::Statement],
) -> impl Iterator<Item = Emission> + 's {
    let finds = fields.get("objectQuery").is_some();
    calls.iter().filter_map(move |statement| {
        let member = match (finds, statement.sql().starts_with("select")) {
            (true, true) => "objectQuery",
            (true, false) => "flush",
            (false, true) => return None,
            (false, false) => "write",
        };
        Some(Emission::of(
            format!("/scenario/{index}/{member}"),
            statement,
        ))
    })
}

/// A step outside every group: a read on the scope, or a write in an
/// attempt of its own, which rolls back instead of committing when the step
/// says `rollback`.
async fn alone(
    context: &Context<'_>,
    step: usize,
    command: Command,
    rollback: bool,
) -> Result<Published, Failure> {
    let writes = match command {
        Command::Find(_, query, delivery) => {
            return Ok(Some(delivery.read(&context.scoped, *query).await?.roots));
        }
        Command::Write(writes) => writes,
    };
    let outcome = context
        .scoped
        .transact(async |tx| -> Result<(), Failure> {
            let mut evidence = resolving_reads(context, tx, step, &writes).await?;
            for (submission, write) in writes.iter().enumerate() {
                submit(tx, write, pointer(step, submission), &mut evidence).await?;
            }
            if rollback {
                Err(Failure::Case(ROLLED_BACK.to_owned()))
            } else {
                Ok(())
            }
        })
        .await;
    match outcome {
        Ok(()) => {
            for write in &writes {
                context.wrote(
                    write.mutation,
                    &write.entity,
                    &write.key,
                    std::slice::from_ref(&write.row),
                );
            }
            Ok(None)
        }
        Err(Failure::Case(message)) if message == ROLLED_BACK => Ok(None),
        Err(failure) => Err(failure),
    }
}

/// The resolving reads an ungrouped write step owes (`m-case-format`
/// *Resolving reads a write owes*): one read per Entity whose existing
/// objects its submissions write against, every one before its first write.
/// A row an earlier submission of the step inserts owes none.
async fn resolving_reads(
    context: &Context<'_>,
    tx: &TxnContext,
    step: usize,
    writes: &[Write],
) -> Result<Evidence, Failure> {
    let owed = writes
        .iter()
        .enumerate()
        .filter(|(submission, write)| {
            write.mutation != Mutation::Insert
                && !writes[..*submission].iter().any(|earlier| {
                    earlier.mutation == Mutation::Insert
                        && earlier.entity == write.entity
                        && earlier.key_value() == write.key_value()
                })
        })
        .filter_map(|(_, write)| write.key_value().map(|key| (write, key.clone())))
        .fold(
            Vec::<(&Write, Vec<Value>)>::new(),
            |mut owed, (write, key)| {
                match owed
                    .iter_mut()
                    .find(|(first, _)| first.entity == write.entity)
                {
                    Some((_, keys)) => keys.push(key),
                    None => owed.push((write, vec![key])),
                }
                owed
            },
        );
    let mut evidence = Evidence::new(context.model.clone());
    for (write, keys) in owed {
        context.expect_read(context.entity(&write.entity)?, &write.key, &keys);
        let found = tx
            .find(Wire::query(write.entity.clone()).is_in(write.key.clone(), keys))
            .await?;
        evidence.read(step, &write.entity, &found.iter().collect::<Vec<_>>())?;
    }
    Ok(evidence)
}

/// The marker an attempt the step rolls back returns.
const ROLLED_BACK: &str = "the step rolls its attempt back";

/// The task holding a group's transaction, local to the run's thread since
/// a transaction's future is `Send` only for a closure whose own future is:
/// it runs each step it is sent
/// against what the group's finds and inserts have answered, and ends the
/// transaction after the last, rolling back when the case states the group
/// rolled back.
fn held(scoped: ScopedDatabase, model: DomainModel, rolls_back: bool) -> Group {
    let (requests, receiver) = mpsc::unbounded_channel::<Request>();
    let receiver = Arc::new(Mutex::new(receiver));
    let fate = tokio::task::spawn_local(async move {
        let evidence: Mutex<Evidence> = Mutex::new(Evidence::new(model));
        let ended = scoped
            .transact(async |tx| -> Result<_, Unfinished> {
                loop {
                    let Some(request) = receiver.lock().await.recv().await else {
                        return Ok(None);
                    };
                    let outcome = perform(tx, request.step, request.command, &evidence).await;
                    match (request.last, rolls_back) {
                        (false, _) => {
                            let _ = request.reply.send(outcome);
                        }
                        (true, false) => return Ok(Some((request.reply, outcome))),
                        (true, true) => return Err(Unfinished::RolledBack(request.reply, outcome)),
                    }
                }
            })
            .await;
        match ended {
            Ok(last) => {
                if let Some((reply, outcome)) = last {
                    let _ = reply.send(outcome);
                }
                "committed"
            }
            Err(Unfinished::RolledBack(reply, outcome)) => {
                let _ = reply.send(outcome);
                "rolledBack"
            }
            Err(Unfinished::Failed) => "rolledBack",
        }
    });
    Group { requests, fate }
}

/// Runs a group's step `step` in its transaction: a read, whose roots later
/// writes may settle against, or writes against what the group holds.
async fn perform(
    tx: &TxnContext,
    step: usize,
    command: Command,
    evidence: &Mutex<Evidence>,
) -> Result<Published, String> {
    match command {
        Command::Find(target, query, delivery) => {
            let roots = delivery
                .read(tx, *query)
                .await
                .map_err(|error| format!("{error} ({})", error.code()))?
                .roots;
            evidence.lock().await.read(step, &target, &roots)?;
            Ok(Some(roots))
        }
        Command::Write(writes) => {
            let mut evidence = evidence.lock().await;
            for (submission, write) in writes.iter().enumerate() {
                submit(tx, write, pointer(step, submission), &mut evidence)
                    .await
                    .map_err(|failure| failure.to_string())?;
            }
            Ok(None)
        }
    }
}

/// The case pointer of a write step's submission.
fn pointer(step: usize, submission: usize) -> String {
    format!("/scenario/{step}/write/{submission}")
}

/// What a unit of work holds to write against, in the order it met them:
/// each object a find's graph reaches, under the find's step and the
/// object's entity, and each object an insert answered under the insert's
/// pointer and entity.
struct Evidence {
    model: DomainModel,
    readings: Vec<(usize, Vec<Reached>)>,
    inserted: Vec<(String, String, Inserted<Wire>)>,
}

/// An object a find's graph reaches, under its entity's name.
type Reached = (String, Node<Wire>);

/// An object a write settles against.
enum Source {
    Read(Node<Wire>),
    Inserted(Inserted<Wire>),
}

impl Evidence {
    fn new(model: DomainModel) -> Self {
        Self {
            model,
            readings: Vec::new(),
            inserted: Vec::new(),
        }
    }

    /// Holds every object `roots`, a read of `target` at step `step`,
    /// reaches: each root, then what its included relationships reach.
    fn read(&mut self, step: usize, target: &str, roots: &[Node<Wire>]) -> Result<(), Unassembled> {
        let entity = corpus::entity(&self.model, target)?;
        let mut reached = Vec::new();
        for node in roots {
            reach(entity, node, &mut reached);
        }
        self.readings.push((step, reached));
        Ok(())
    }

    /// The object `write` settles against: the one its `on` names, else its
    /// unit's own insert of it, else its unit's latest reading of it.
    fn source(&self, write: &Write) -> Result<Source, Unassembled> {
        let key = write.key_value();
        let names = |object: parallax::WireObject| object.get(&write.key) == key;
        let read = |step: Option<usize>| {
            self.readings
                .iter()
                .rev()
                .filter(|(read, _)| step.is_none_or(|step| *read == step))
                .find_map(|(_, nodes)| {
                    nodes
                        .iter()
                        .find(|(entity, node)| *entity == write.entity && names(node.to_wire()))
                })
                .map(|(_, node)| Source::Read(node.clone()))
        };
        let inserted = |pointer: Option<&str>| {
            self.inserted
                .iter()
                .rev()
                .find(|(at, entity, inserted)| {
                    *entity == write.entity
                        && pointer
                            .map_or_else(|| names(inserted.to_wire()), |pointer| at == pointer)
                })
                .map(|(_, _, inserted)| Source::Inserted(inserted.clone()))
        };
        match &write.on {
            Some(On::Find(step)) => read(Some(*step)),
            Some(On::Insert(pointer)) => inserted(Some(pointer)),
            None => inserted(None).or_else(|| read(None)),
        }
        .ok_or_else(|| format!("no evidence holds the {} row {key:?}", write.entity))
    }
}

/// Pushes `node`, an object of `entity`, onto `reached` under its entity's
/// name, then each object a relationship its read included at its path
/// reaches.
fn reach(entity: EntityMetadata<'_>, node: &Node<Wire>, reached: &mut Vec<Reached>) {
    reached.push((entity.identity().to_string(), node.clone()));
    for relationship in entity.relationships() {
        let target = relationship.target();
        if reaches_many(relationship) {
            for related in node.many(relationship.name()).into_iter().flatten() {
                reach(target, &related, reached);
            }
        } else if let Ok(Some(related)) = node.one(relationship.name()) {
            reach(target, &related, reached);
        }
    }
}

/// Submits `write`, the submission at `pointer`, against what `evidence`
/// holds, which then holds the object an insert answers.
async fn submit(
    tx: &TxnContext,
    write: &Write,
    pointer: String,
    evidence: &mut Evidence,
) -> Result<(), Failure> {
    let assign = |draft: &mut WireDraft| {
        write
            .row
            .iter()
            .filter(|(name, _)| *name != write.key)
            .for_each(|(name, value)| draft.set(name.clone(), value.clone()));
    };
    match write.mutation {
        Mutation::Insert => {
            let payload = write
                .row
                .iter()
                .fold(Wire::row(write.entity.clone()), |payload, (name, value)| {
                    payload.set(name.clone(), value.clone())
                });
            let inserted = tx.insert(payload).await?;
            evidence
                .inserted
                .push((pointer, write.entity.clone(), inserted));
        }
        Mutation::Amend => match evidence.source(write)? {
            Source::Read(node) => tx.amend(node.edit(assign)).await?,
            Source::Inserted(inserted) => tx.amend(inserted.edit(assign)).await?,
        },
        Mutation::Delete => match evidence.source(write)? {
            Source::Read(node) => tx.delete(&node).await?,
            Source::Inserted(inserted) => tx.delete(&inserted).await?,
        },
    }
    Ok(())
}

/// A write step's submission: its mutation, its entity, the row it names
/// and the evidence its `on` names.
fn write(context: &Context<'_>, entry: &JsonValue) -> Result<Write, Unassembled> {
    let JsonValue::Mapping(entry) = entry else {
        return Err("a write entry is not a mapping".to_owned());
    };
    let mutation = match entry.get("mutation") {
        Some(JsonValue::String(mutation)) => writes::mutation(mutation)?,
        _ => return Err("a write entry names no mutation".to_owned()),
    };
    let name = match entry.get("entity") {
        Some(JsonValue::String(entity)) => entity.clone(),
        _ => return Err("a write entry names no entity".to_owned()),
    };
    let entity = context.entity(&name)?;
    let row = match entry.get("row") {
        Some(JsonValue::Mapping(row)) => writes::values(entity, row)?,
        _ => return Err("a write entry names no row".to_owned()),
    };
    let on = match entry.get("on") {
        None => None,
        Some(JsonValue::Integer(step)) => Some(On::Find(
            step.as_i64()
                .and_then(|step| usize::try_from(step).ok())
                .ok_or_else(|| "a write entry's `on` is no step index".to_owned())?,
        )),
        Some(JsonValue::String(pointer)) => Some(On::Insert(pointer.clone())),
        Some(_) => return Err("a write entry's `on` is neither an index nor a pointer".to_owned()),
    };
    Ok(Write {
        mutation,
        entity: name,
        key: writes::key(entity)?.name().to_owned(),
        row: row
            .into_iter()
            .map(|(attribute, value)| (attribute.name().to_owned(), value))
            .collect(),
        on,
    })
}

/// A `mutate` action: an edit of the row `source` published, which changes
/// no published value and reaches no database. A `mutate` naming an
/// earlier one edits that one's source, since an edit holds its source
/// rather than being a row to edit again; one setting nothing is an edit
/// with no assignment.
fn mutate(
    fields: &parallax_yaml_json::Mapping,
    source: Option<&[Node<Wire>]>,
    offline: bool,
) -> Result<(), Unassembled> {
    let Some(node) = source.and_then(<[Node<Wire>]>::first) else {
        // The stand-in answers a find with no rows, so a compile has no row
        // to edit, and an edit emits nothing either way.
        return if offline {
            Ok(())
        } else {
            Err("a mutate names no published row".to_owned())
        };
    };
    let set = match fields.get("set") {
        None => None,
        Some(JsonValue::Mapping(set)) => Some(set),
        Some(_) => return Err("a mutate's set is not a mapping".to_owned()),
    };
    let before = node.to_wire();
    let _edit = node.edit(|draft| {
        set.into_iter()
            .flat_map(parallax_yaml_json::Mapping::iter)
            .filter_map(|(name, literal)| match literal {
                JsonValue::String(text) => Some((name, Value::String(text.clone()))),
                _ => None,
            })
            .for_each(|(name, value)| draft.set(name, value));
    });
    (node.to_wire() == before)
        .then_some(())
        .ok_or_else(|| "an edit changed the row it edits".to_owned())
}

/// An `access` action: the contents its `path` reaches from the roots
/// `source` published, the read step `read` authors, walked over each
/// root's Wire value, keyed by the local name of the entity the path ends
/// at. A path through any to-many relationship reaches its non-null
/// terminals, and one of to-one relationships alone one terminal per root,
/// null where its branch reached none (`m-case-format` *Relationship
/// contents at a step*).
fn access(
    context: &Context<'_>,
    fields: &parallax_yaml_json::Mapping,
    read: &JsonValue,
    source: Option<&[Node<Wire>]>,
) -> Result<JsonValue, Unassembled> {
    let Some(JsonValue::String(path)) = fields.get("path") else {
        return Err("an access names no path".to_owned());
    };
    let query = match read {
        JsonValue::Mapping(read) => read.get("objectQuery").map(target),
        _ => None,
    };
    let mut entity = context.entity(query.unwrap_or_default())?;
    let mut reached: Vec<Option<JsonValue>> = source
        .into_iter()
        .flatten()
        .map(|node| {
            to_value(&node.to_wire())
                .map(Some)
                .map_err(|error| error.to_string())
        })
        .collect::<Result<_, _>>()?;
    let mut fanned = false;
    for hop in path.split('.') {
        let relationship = entity
            .relationship(hop)
            .ok_or_else(|| format!("{} has no relationship {hop}", entity.identity()))?;
        let many = reaches_many(relationship);
        fanned |= many;
        let mut next = Vec::new();
        for node in reached {
            let Some(JsonValue::Mapping(members)) = node else {
                if !many {
                    next.push(None);
                }
                continue;
            };
            match members.get(hop) {
                None => {
                    return Err(format!(
                        "the read retained no {path}: it did not include {hop}"
                    ));
                }
                Some(JsonValue::Sequence(targets)) => {
                    next.extend(targets.iter().cloned().map(Some));
                }
                Some(JsonValue::Null) => next.push(None),
                Some(target) => next.push(Some(target.clone())),
            }
        }
        reached = next;
        entity = relationship.target();
    }
    let terminals = reached
        .into_iter()
        .filter_map(|terminal| match terminal {
            Some(terminal) => Some(terminal),
            None => (!fanned).then_some(JsonValue::Null),
        })
        .collect();
    Ok(object([(
        entity.identity().name().to_owned(),
        JsonValue::Sequence(terminals),
    )]))
}

/// Whether `relationship` reaches many entities from one.
fn reaches_many(relationship: RelationshipMetadata<'_>) -> bool {
    match relationship.kind() {
        RelationshipKind::Defining { cardinality, .. } => cardinality == Cardinality::OneToMany,
        RelationshipKind::Reverse { reverse_of } => matches!(
            reverse_of.kind(),
            RelationshipKind::Defining {
                cardinality: Cardinality::ManyToOne,
                ..
            }
        ),
    }
}
