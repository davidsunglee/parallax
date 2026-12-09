//! A scenario: its steps in authored order, each `uow` group one held
//! transaction on a task of its own, and every other step its own boundary.

use std::collections::BTreeMap;
use std::sync::Arc;

use parallax::{Node, Readable, ScopedDatabase, Snapshot, TxnContext, Value, Wire, WireQuery};
use parallax_yaml_json::JsonValue;
use tokio::sync::{Mutex, mpsc, oneshot};

use super::writes::{self, Mutation};
use super::{Context, Emission, Failure, Ran, count, object};
use crate::corpus::Unassembled;

/// One write a step submits, owned so a group's task can carry it.
#[derive(Clone)]
struct Write {
    mutation: Mutation,
    entity: String,
    key: String,
    rows: Vec<Vec<(String, Value)>>,
}

impl Write {
    fn key_of(&self, row: &[(String, Value)]) -> Option<Value> {
        row.iter()
            .find(|(name, _)| *name == self.key)
            .map(|(_, value)| value.clone())
    }
}

/// What a step asks of its transaction.
enum Command {
    Find(WireQuery),
    Write(Vec<Write>),
}

/// What a step published: the rows a find read.
type Published = Option<Snapshot<Wire>>;

/// A step a group's task runs, and where it answers.
struct Request {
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
    let mut published: Vec<Published> = Vec::new();
    for (index, step) in steps.iter().enumerate() {
        let JsonValue::Mapping(fields) = step else {
            return Err(Failure::Case(format!("step {index} is not a mapping")));
        };
        let mark = context.ledger.mark();
        let command = command(context, index, fields, &published)?;
        let outcome: Published = match (command, &labels[index]) {
            (None, _) => None,
            (Some(command), None) => {
                let rollback = matches!(fields.get("rollback"), Some(JsonValue::Bool(true)));
                alone(context, command, rollback).await?
            }
            (Some(command), Some(label)) => {
                let last = labels[index + 1..]
                    .iter()
                    .all(|later| later.as_deref() != Some(label));
                let group = groups
                    .entry(label.clone())
                    .or_insert_with(|| held(context.scoped.clone(), rolled_back(context, label)));
                let (reply, answer) = oneshot::channel();
                group
                    .requests
                    .send(Request {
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
        if let (Some(snapshot), Some(JsonValue::Mapping(query))) =
            (&outcome, fields.get("objectQuery"))
        {
            let target = match query.get("target") {
                Some(JsonValue::String(target)) => target.as_str(),
                _ => "",
            };
            step_rows.push(object([
                ("at", JsonValue::String(format!("/scenario/{index}"))),
                ("rows", context.rows(target, snapshot)?),
            ]));
        }
        published.push(outcome);
    }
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
    let calls = context.ledger.mark();
    let observations = [
        ("databaseCalls", count(calls)),
        ("stepDatabaseCalls", JsonValue::Sequence(step_calls)),
        ("stepRows", JsonValue::Sequence(step_rows)),
    ]
    .into_iter()
    .chain((!units.is_empty()).then(|| ("units", object(units))))
    .collect();
    Ok(Ran {
        emissions,
        observations,
    })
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

/// What step `index` asks of its transaction: none for an action, which
/// runs here.
fn command(
    context: &Context<'_>,
    index: usize,
    fields: &parallax_yaml_json::Mapping,
    published: &[Published],
) -> Result<Option<Command>, Failure> {
    match (
        fields.get("objectQuery"),
        fields.get("write"),
        fields.get("action"),
    ) {
        (Some(query), None, None) => Ok(Some(Command::Find(context.query(query)?.1))),
        (None, Some(JsonValue::Sequence(entries)), None) => Ok(Some(Command::Write(
            entries
                .iter()
                .map(|entry| write(context, entry))
                .collect::<Result<_, _>>()?,
        ))),
        (None, None, Some(JsonValue::String(action))) if action == "mutate" => {
            mutate(fields, published, context.offline())?;
            Ok(None)
        }
        _ => Err(Failure::Case(format!(
            "Rust runs no step like step {index}"
        ))),
    }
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

/// A step outside every group: a find on the scope, or a write in an
/// attempt of its own, which rolls back instead of committing when the step
/// says `rollback`.
async fn alone(
    context: &Context<'_>,
    command: Command,
    rollback: bool,
) -> Result<Published, Failure> {
    let writes = match command {
        Command::Find(query) => return Ok(Some(context.scoped.find(query).await?)),
        Command::Write(writes) => writes,
    };
    let outcome = context
        .scoped
        .transact(async |tx| -> Result<(), Failure> {
            for write in &writes {
                let sources = resolved(context, tx, write).await?;
                submit(tx, write, &sources).await?;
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
                context.wrote(write.mutation, &write.entity, &write.key, &write.rows);
            }
            Ok(None)
        }
        Err(Failure::Case(message)) if message == ROLLED_BACK => Ok(None),
        Err(failure) => Err(failure),
    }
}

/// The objects an ungrouped write amends or deletes, found in one read of
/// its attempt.
async fn resolved(
    context: &Context<'_>,
    tx: &TxnContext,
    write: &Write,
) -> Result<Vec<Node<Wire>>, Failure> {
    if write.mutation == Mutation::Insert {
        return Ok(Vec::new());
    }
    let keys: Vec<Value> = write
        .rows
        .iter()
        .filter_map(|row| write.key_of(row))
        .collect();
    context.expect_read(context.entity(&write.entity)?, &write.key, &keys);
    let found = tx
        .find(Wire::query(write.entity.clone()).is_in(write.key.clone(), keys))
        .await?;
    Ok(found.iter().collect())
}

/// The marker an attempt the step rolls back returns.
const ROLLED_BACK: &str = "the step rolls its attempt back";

/// The task holding a group's transaction, local to the run's thread since
/// a transaction's future is `Send` only for a closure whose own future is:
/// it runs each step it is sent
/// against what the group's finds have published, and ends the transaction
/// after the last, rolling back when the case states the group rolled back.
fn held(scoped: ScopedDatabase, rolls_back: bool) -> Group {
    let (requests, receiver) = mpsc::unbounded_channel::<Request>();
    let receiver = Arc::new(Mutex::new(receiver));
    let fate = tokio::task::spawn_local(async move {
        let found: Mutex<Vec<Node<Wire>>> = Mutex::new(Vec::new());
        let ended = scoped
            .transact(async |tx| -> Result<_, Unfinished> {
                loop {
                    let Some(request) = receiver.lock().await.recv().await else {
                        return Ok(None);
                    };
                    let outcome = perform(tx, request.command, &found).await;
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

/// Runs a group's step in its transaction: a find, whose rows later writes
/// may name, or writes against the objects its finds published.
async fn perform(
    tx: &TxnContext,
    command: Command,
    found: &Mutex<Vec<Node<Wire>>>,
) -> Result<Published, String> {
    match command {
        Command::Find(query) => {
            let snapshot = tx
                .find(query)
                .await
                .map_err(|error| format!("{error} ({})", error.code()))?;
            found.lock().await.extend(snapshot.iter());
            Ok(Some(snapshot))
        }
        Command::Write(writes) => {
            let sources = found.lock().await.clone();
            for write in &writes {
                submit(tx, write, &sources)
                    .await
                    .map_err(|failure| failure.to_string())?;
            }
            Ok(None)
        }
    }
}

/// Submits `write`'s rows, amending and deleting the objects `sources`
/// hold.
async fn submit(tx: &TxnContext, write: &Write, sources: &[Node<Wire>]) -> Result<(), Failure> {
    for row in &write.rows {
        let source = || {
            let key = write.key_of(row);
            sources
                .iter()
                .find(|node| node.to_wire().get(&write.key) == key.as_ref())
                .ok_or_else(|| format!("no source holds the {} row {key:?}", write.entity))
        };
        match write.mutation {
            Mutation::Insert => {
                let payload = row
                    .iter()
                    .fold(Wire::row(write.entity.clone()), |payload, (name, value)| {
                        payload.set(name.clone(), value.clone())
                    });
                tx.insert(payload).await?;
            }
            Mutation::Amend => {
                let edit = source()?.edit(|draft| {
                    row.iter()
                        .filter(|(name, _)| *name != write.key)
                        .for_each(|(name, value)| draft.set(name.clone(), value.clone()));
                });
                tx.amend(edit).await?;
            }
            Mutation::Delete => tx.delete(source()?).await?,
        }
    }
    Ok(())
}

/// A buffered write entry: its mutation, its entity and the row it names.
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
    Ok(Write {
        mutation,
        entity: name,
        key: writes::key(entity)?.name().to_owned(),
        rows: vec![
            row.into_iter()
                .map(|(attribute, value)| (attribute.name().to_owned(), value))
                .collect(),
        ],
    })
}

/// A `mutate` action: an edit of a row an earlier step published, which
/// changes no published value and reaches no database.
fn mutate(
    fields: &parallax_yaml_json::Mapping,
    published: &[Published],
    offline: bool,
) -> Result<(), Unassembled> {
    let on = match fields.get("on") {
        Some(JsonValue::Integer(on)) => on.as_i64().and_then(|on| usize::try_from(on).ok()),
        _ => None,
    };
    let Some(node) = on
        .and_then(|on| published.get(on))
        .and_then(Option::as_ref)
        .and_then(Snapshot::first)
    else {
        // The stand-in answers a find with no rows, so a compile has no row
        // to edit, and an edit emits nothing either way.
        return if offline {
            Ok(())
        } else {
            Err("a mutate names no published row".to_owned())
        };
    };
    let JsonValue::Mapping(set) = fields.get("set").unwrap_or(&JsonValue::Null) else {
        return Err("a mutate sets nothing".to_owned());
    };
    let before = node.to_wire();
    let _edit = node.edit(|draft| {
        set.iter()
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
