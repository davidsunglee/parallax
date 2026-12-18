//! A scenario: its steps in authored order, each `uow` group one held
//! transaction on a task of its own, and every other step its own boundary.
//! An action reaches no database: a `mutate` edits the row its source read
//! published, and an `access` walks the Wire graph that read retained.
//!
//! A group runs to commit unless the case states it a plain rollback, which
//! abandons it once its last step has run. A group a flush failure ends
//! reports that failure as the error itself carries it, where the flush
//! ran. A submission declaring the refusal its verb raises is caught at the
//! call and reported under `errors`, and its unit carries on.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::sync::Arc;

use parallax::{
    DomainModel, EntityMetadata, Node, ScopedDatabase, Timestamp, TxnContext, Value, Wire,
    WireQuery,
};
use parallax_core::FieldMetadata;
use parallax_yaml_json::{JsonValue, Mapping, to_value};
use tokio::sync::{Mutex, mpsc, oneshot};

use super::fixtures;
use super::options::optimistic_retries;
use super::reads::{Delivered, Delivery};
use super::recording::Purpose;
use super::writes::{self, Evidence, Write};
use super::{Call, Context, Emission, Failure, Ran, concrete_of, count, object};
use crate::corpus::{self, Unassembled};
use crate::wire;

/// What a step asks of its transaction.
#[derive(Clone)]
enum Command {
    Find(String, Box<WireQuery>, Delivery),
    Write(Vec<Write>),
}

/// What a step published: the roots a find, page or stream delivered.
type Published = Option<Vec<Node<Wire>>>;

/// What a step answered: what it published, and each submission its verb
/// refused as the submission declares, by pointer and code.
#[derive(Default)]
struct Answer {
    published: Published,
    refused: Vec<(String, &'static str)>,
}

impl From<Published> for Answer {
    fn from(published: Published) -> Self {
        Self {
            published,
            refused: Vec::new(),
        }
    }
}

/// Where a group's step answers.
type Reply = oneshot::Sender<Result<Answer, String>>;

/// A step a group's task runs, and where it answers.
struct Request {
    step: usize,
    command: Command,
    last: bool,
    reply: Reply,
}

/// How a group's transaction ended other than by committing.
enum Unfinished {
    /// The case states the group a plain rollback, so it abandons its unit
    /// once its last step has run.
    Abandoned,
    /// A failure ended the unit: a flush the step `at` ran, or the commit's
    /// where `at` is `None`.
    Failed {
        at: Option<usize>,
        error: parallax::Error,
    },
    /// A step met a failure the case declares nowhere.
    Broken,
    /// A replay of the group's steps met a failure its first attempt did
    /// not.
    Diverged(String),
}

impl From<parallax::Error> for Unfinished {
    fn from(error: parallax::Error) -> Self {
        Self::Failed { at: None, error }
    }
}

impl parallax::TransactionError for Unfinished {
    fn parallax_error(&self) -> Option<&parallax::Error> {
        match self {
            Self::Failed { error, .. } => Some(error),
            Self::Abandoned | Self::Broken | Self::Diverged(_) => None,
        }
    }
}

/// A group's held transaction, and the fate its task reports once it ends.
struct Group {
    requests: mpsc::UnboundedSender<Request>,
    fate: tokio::task::JoinHandle<Result<JsonValue, String>>,
}

impl Group {
    /// What the group's step `step` answers, `last` where no later step
    /// belongs to the group.
    async fn ask(
        &self,
        label: &str,
        step: usize,
        command: Command,
        last: bool,
    ) -> Result<Answer, Failure> {
        let (reply, answer) = oneshot::channel();
        self.requests
            .send(Request {
                step,
                command,
                last,
                reply,
            })
            .map_err(|_| format!("the {label} unit ended before step {step}"))?;
        Ok(answer
            .await
            .map_err(|_| format!("the {label} unit ended during step {step}"))??)
    }
}

pub(super) async fn run(context: &Context<'_>) -> Result<Ran, Failure> {
    let Some(JsonValue::Sequence(steps)) = context.case.when().get("scenario") else {
        return Err(Failure::Case("the case authors no scenario".to_owned()));
    };
    refuse_a_replayable_conflict(context)?;
    super::given::apply(context).await?;
    let state_graded = context.case.state_graded();
    let labels: Vec<Option<String>> = steps.iter().map(label).collect();
    let mut groups: BTreeMap<String, Group> = BTreeMap::new();
    let mut emissions = Vec::new();
    let mut step_rows = Vec::new();
    let mut step_calls = Vec::new();
    let mut step_graphs = Vec::new();
    let mut errors = Vec::new();
    let mut published: Vec<Published> = Vec::new();
    // The rows each step's value publishes: a read's, and the copy a
    // `mutate` derives.
    let mut values: Vec<Option<JsonValue>> = Vec::new();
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
        if command.is_some() {
            expect_rows(context, fields)?;
        }
        context.clock.set(instant(steps, &labels, index)?);
        let answer = match command {
            None => Answer::default(),
            Some(command) => {
                answer(context, &mut groups, (&labels, index), fields, command).await?
            }
        };
        errors.extend(answer.refused.into_iter().map(|(at, code)| {
            object([
                ("at", JsonValue::String(at)),
                ("errorClass", JsonValue::String(code.to_owned())),
            ])
        }));
        let outcome = answer.published;
        let calls = context.ledger.since(mark);
        if !state_graded {
            emissions.extend(step_emissions(index, fields, &calls));
            step_calls.push(object([
                ("at", JsonValue::String(format!("/scenario/{index}"))),
                ("databaseCalls", count(calls.len())),
            ]));
        }
        let (rows, graph) = observed(context, fields, outcome.as_ref(), accessed)?;
        let (rows, value) = valued(
            context,
            fields,
            rows,
            source.map(|read| &steps[read]),
            &values,
        )?;
        values.push(value);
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
        ("stepRows", JsonValue::Sequence(step_rows)),
    ]
    .into_iter()
    .chain((!state_graded).then_some(("stepDatabaseCalls", JsonValue::Sequence(step_calls))))
    .chain((!step_graphs.is_empty()).then_some(("stepGraphs", JsonValue::Sequence(step_graphs))))
    .chain((!errors.is_empty()).then_some(("errors", JsonValue::Sequence(errors))))
    .chain((!units.is_empty()).then(|| ("units", object(units))))
    .chain(table_state.map(|state| ("tableState", state)))
    .collect();
    Ok(Ran {
        emissions,
        observations,
    })
}

/// Refuses, before any group runs, a case grading a group an optimistic
/// conflict rolls back under a policy that would replay it
/// (`m-case-format` *Grouping steps into one unit of work*).
fn refuse_a_replayable_conflict(context: &Context<'_>) -> Result<(), Failure> {
    let Some(JsonValue::Mapping(units)) = context.case.then().get("units") else {
        return Ok(());
    };
    let graded = units.iter().any(|(_, unit)| {
        member(unit, "flushFailure").and_then(|failure| member(failure, "shortfall"))
            == Some(&JsonValue::String("optimisticConflict".to_owned()))
    });
    let bound = optimistic_retries(context.options.resolved().retry_policy());
    if graded && bound > 0 {
        return Err(Failure::Case(format!(
            "the case grades a group an optimistic conflict rolls back, and its transactions \
             resolve maxRetries {bound}, under which the conflict would run again"
        )));
    }
    Ok(())
}

/// The fields of `concrete` a stated row names by their columns, by name.
#[expect(
    clippy::expect_used,
    reason = "each field of an entity has a name of its own"
)]
fn stated_fields(concrete: EntityMetadata<'_>, columns: &Mapping) -> Mapping {
    Mapping::from_entries(concrete.fields().filter_map(|field| {
        columns
            .get(column(field))
            .map(|literal| (field.name().to_owned(), literal.clone()))
    }))
    .expect("an entity names each field once")
}

/// The key a published row holds `field` under: its column's name.
fn column(field: FieldMetadata<'_>) -> &str {
    match field {
        FieldMetadata::Attribute(attribute) => attribute.column(),
        FieldMetadata::ValueObject(occurrence) => occurrence.column(),
    }
}

fn member<'v>(value: &'v JsonValue, key: &str) -> Option<&'v JsonValue> {
    match value {
        JsonValue::Mapping(fields) => fields.get(key),
        _ => None,
    }
}

/// The fate each group's task reports once its unit ends, by label.
async fn fates(groups: BTreeMap<String, Group>) -> Result<Vec<(String, JsonValue)>, Failure> {
    let mut units = Vec::new();
    for (label, group) in groups {
        drop(group.requests);
        let fate = group
            .fate
            .await
            .map_err(|error| format!("the {label} unit's task failed: {error}"))?
            .map_err(|error| format!("the {label} unit: {error}"))?;
        units.push((label, fate));
    }
    Ok(units)
}

/// Whether the case states the group `label` a plain rollback: rolled back
/// with no flush failure, so it is abandoned once its last step has run.
fn abandons(context: &Context<'_>, label: &str) -> bool {
    let unit = match context.case.then().get("units") {
        Some(JsonValue::Mapping(units)) => units.get(label),
        _ => None,
    };
    unit.is_some_and(|unit| {
        member(unit, "outcome") == Some(&JsonValue::String("rolledBack".to_owned()))
            && member(unit, "flushFailure").is_none()
    })
}

/// What the read or write step `index` asks of its transaction.
fn command(
    context: &Context<'_>,
    index: usize,
    fields: &Mapping,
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
        (None, Some(JsonValue::Sequence(entries))) => {
            let mut writes = Vec::new();
            for entry in entries {
                let JsonValue::Mapping(entry) = entry else {
                    return Err(Failure::Case("a write entry is not a mapping".to_owned()));
                };
                writes.extend(Write::parse(&context.model, entry)?);
            }
            Ok(Some(Command::Write(writes)))
        }
        _ => Err(Failure::Case(format!(
            "Rust runs no step like step {index}"
        ))),
    }
}

/// Before a compile's read step that states one statement, has the
/// stand-in answer it with the rows the step states, since the stand-in
/// evaluates no SQL and a later write may settle against what it
/// publishes.
fn expect_rows(context: &Context<'_>, fields: &Mapping) -> Result<(), Unassembled> {
    let (Some(query), Some(JsonValue::Sequence(rows)), Some(JsonValue::Sequence(statements))) = (
        fields.get("objectQuery"),
        fields.get("expectRows"),
        fields.get("statements"),
    ) else {
        return Ok(());
    };
    if !context.offline() || statements.len() != 1 {
        return Ok(());
    }
    let entity = context.entity(target(query))?;
    let selected = context.selected(entity, Some(query))?;
    let rows = rows
        .iter()
        .map(|row| {
            let JsonValue::Mapping(columns) = row else {
                return Err(format!("{row:?} is no row"));
            };
            let concrete = concrete_of(entity, columns)?;
            let row = fixtures::row(concrete, &stated_fields(concrete, columns))?;
            let stored = fixtures::columns(concrete, &row);
            Ok(entity.read_cells(&selected, concrete, |column| {
                stored
                    .iter()
                    .find(|(held, _)| held.name() == column.name())
                    .map_or(wire::Cell::Value(Value::Null), |(_, cell)| cell.clone())
            }))
        })
        .collect::<Result<_, _>>()?;
    context.answer(rows);
    Ok(())
}

/// The statements step `index` presented, under the pointer each golden is
/// authored at: a find's read and the Flush before it, and a write's DML,
/// less the reads that resolve its sources, acquire its targets or read a
/// flush's coverage, which are counted and never authored. A find's own
/// reads follow everything its Flush presented.
///
/// The port reports no Flush boundary, so the Flush is taken to end at its
/// last non-read call. A Flush that ends in coverage reads, or presents no
/// DML at all, has those reads attributed to the find.
fn step_emissions<'s>(
    index: usize,
    fields: &Mapping,
    calls: &'s [Call],
) -> impl Iterator<Item = Emission> + 's {
    let finds = fields.get("objectQuery").is_some();
    let flushed = calls
        .iter()
        .rposition(|call| call.purpose != Purpose::Read)
        .map_or(0, |last| last + 1);
    calls
        .iter()
        .enumerate()
        .filter_map(move |(position, call)| {
            let member = match (finds, call.purpose) {
                (true, Purpose::Read) if position >= flushed => "objectQuery",
                (_, Purpose::Read) => return None,
                (true, _) => "flush",
                (false, _) => "write",
            };
            Some(Emission::of(format!("/scenario/{index}/{member}"), call))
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
) -> Result<Answer, Failure> {
    let writes = match command {
        Command::Find(_, query, delivery) => {
            let delivered = delivery.read(&context.scoped, *query).await?;
            return Ok(Some(delivered.nodes()?).into());
        }
        Command::Write(writes) => writes,
    };
    let refused = RefCell::new(Vec::new());
    let outcome = context
        .scoped
        .transact(async |tx| -> Result<(), Failure> {
            refused.borrow_mut().clear();
            writes::submit_all(context, tx, step, &writes, |at, code| {
                refused.borrow_mut().push((at, code));
            })
            .await?;
            if rollback {
                Err(Failure::Case(ROLLED_BACK.to_owned()))
            } else {
                Ok(())
            }
        })
        .await;
    let answer = Answer {
        published: None,
        refused: refused.into_inner(),
    };
    match outcome {
        Ok(()) => {
            for write in &writes {
                context.wrote(write)?;
            }
            Ok(answer)
        }
        Err(Failure::Case(message)) if message == ROLLED_BACK => Ok(answer),
        Err(failure) => Err(failure),
    }
}

/// The marker an attempt the step rolls back returns.
const ROLLED_BACK: &str = "the step rolls its attempt back";

/// The task holding a group's transaction, local to the run's thread since
/// a transaction's future is `Send` only for a closure whose own future is:
/// it runs each step it is sent against what the group's finds and inserts
/// have answered, and ends the transaction after the last, abandoning it
/// when the case states the group a plain rollback. A replay the retry
/// policy runs performs every step the group has run again, at the group's
/// same instant, and answers none of them twice (`m-case-format` *Unit
/// fates*). The last step answers once the transaction has ended, and a
/// find whose Flush failed once a replay runs it through or the
/// transaction ends, each with what its latest attempt published: the
/// commit's Flush is the last step's own, and no later step runs while the
/// group retries.
fn held(scoped: ScopedDatabase, model: DomainModel, abandons: bool) -> Group {
    let (requests, receiver) = mpsc::unbounded_channel::<Request>();
    let receiver = Arc::new(Mutex::new(receiver));
    let fate = tokio::task::spawn_local(async move {
        let evidence: Mutex<Evidence> = Mutex::new(Evidence::new(model.clone()));
        let waiting: Mutex<Option<Waiting>> = Mutex::new(None);
        let performed: Mutex<Vec<(usize, Command)>> = Mutex::new(Vec::new());
        let finished = Cell::new(false);
        let ended = scoped
            .transact(async |tx| -> Result<(), Unfinished> {
                let replayed = performed.lock().await.clone();
                for (step, command) in replayed {
                    let outcome = perform(tx, step, command, &evidence).await;
                    let mut waiting = waiting.lock().await;
                    match outcome {
                        Ok(answer) => Waiting::replace(&mut waiting, step, answer),
                        Err(Halt::Flush(error)) => {
                            Waiting::replace(&mut waiting, step, Waiting::unpublished());
                            return Err(Unfinished::Failed {
                                at: Some(step),
                                error,
                            });
                        }
                        Err(Halt::Broken(message)) => return Err(Unfinished::Diverged(message)),
                    }
                }
                if finished.get() {
                    return if abandons {
                        Err(Unfinished::Abandoned)
                    } else {
                        Ok(())
                    };
                }
                if let Some(waiting) = waiting.lock().await.take() {
                    waiting.answer();
                }
                loop {
                    let Some(request) = receiver.lock().await.recv().await else {
                        return Ok(());
                    };
                    let step = request.step;
                    performed.lock().await.push((step, request.command.clone()));
                    finished.set(request.last);
                    let (answer, halted) = match perform(tx, step, request.command, &evidence).await
                    {
                        Ok(answer) => (answer, None),
                        Err(Halt::Flush(error)) => (
                            Waiting::unpublished(),
                            Some(Unfinished::Failed {
                                at: Some(step),
                                error,
                            }),
                        ),
                        Err(Halt::Broken(message)) => {
                            let _ = request.reply.send(Err(message));
                            return Err(Unfinished::Broken);
                        }
                    };
                    if !request.last && halted.is_none() {
                        let _ = request.reply.send(Ok(answer));
                        continue;
                    }
                    *waiting.lock().await = Some(Waiting {
                        step,
                        reply: request.reply,
                        answer,
                    });
                    return match halted {
                        Some(halted) => Err(halted),
                        None if abandons => Err(Unfinished::Abandoned),
                        None => Ok(()),
                    };
                }
            })
            .await;
        if let Some(waiting) = waiting.lock().await.take() {
            waiting.answer();
        }
        let outcome = |outcome: &str| ("outcome", JsonValue::String(outcome.to_owned()));
        match ended {
            Ok(()) => Ok(object([outcome("committed")])),
            Err(Unfinished::Abandoned | Unfinished::Broken) => Ok(object([outcome("rolledBack")])),
            Err(Unfinished::Failed { at, error }) => match flush_failure(&model, &error, at) {
                Some(failure) => Ok(object([outcome("rolledBack"), ("flushFailure", failure)])),
                None => Err(format!("{error} ({})", error.code())),
            },
            Err(Unfinished::Diverged(message)) => Err(format!("a replay of its steps: {message}")),
        }
    });
    Group { requests, fate }
}

/// A group's step whose answer waits on its attempt's fate, and what its
/// latest attempt answered.
struct Waiting {
    step: usize,
    reply: Reply,
    answer: Answer,
}

impl Waiting {
    /// What a find whose Flush failed answers: no root, though it still
    /// owns its `stepRows` entry.
    fn unpublished() -> Answer {
        Some(Vec::new()).into()
    }

    /// Takes `answer` as what step `step` answers, where it is the waiting
    /// step.
    fn replace(waiting: &mut Option<Self>, step: usize, answer: Answer) {
        if let Some(waiting) = waiting.as_mut().filter(|waiting| waiting.step == step) {
            waiting.answer = answer;
        }
    }

    fn answer(self) {
        let _ = self.reply.send(Ok(self.answer));
    }
}

/// Why a group's step ended its unit.
enum Halt {
    /// The Flush a find ran failed.
    Flush(parallax::Error),
    /// The step failed otherwise.
    Broken(String),
}

impl From<Unassembled> for Halt {
    fn from(message: Unassembled) -> Self {
        Self::Broken(message)
    }
}

/// The flush failure `error` reports, run by step `at` or, where `at` is
/// `None`, by the commit: the object it names, and its Shortfall or, for a
/// Temporal Conflict, its error (`m-conformance-adapter` *Unit fates*).
/// None where `error` reports neither.
fn flush_failure(
    model: &DomainModel,
    error: &parallax::Error,
    at: Option<usize>,
) -> Option<JsonValue> {
    let (entity, key, outcome) = if let Some(conflict) = error.as_temporal_conflict() {
        let outcome = ("error", "temporalConflict");
        (conflict.entity(), conflict.key(), outcome)
    } else {
        let shortfall = match error.code() {
            "missing-target" => "missingTarget",
            "stale-write" => "staleWrite",
            "optimistic-lock-conflict" => "optimisticConflict",
            "write-precondition-failed" => "failedPrecondition",
            _ => return None,
        };
        let effect = error.as_write_effect()?;
        (
            effect.entity(),
            effect.keys().next()?,
            ("shortfall", shortfall),
        )
    };
    let entity = corpus::entity(model, &entity.to_string()).ok()?;
    let key = object(
        entity
            .key_fields()
            .zip(key)
            .map(|(field, value)| (entity.field(field).name().to_owned(), wire::literal(value))),
    );
    let at = at.map_or_else(|| JsonValue::String("commit".to_owned()), count);
    Some(object([
        ("at", at),
        ("entity", JsonValue::String(entity.identity().to_string())),
        ("key", key),
        (outcome.0, JsonValue::String(outcome.1.to_owned())),
    ]))
}

/// Whether `error` is a failure a Flush reports: one with a write effect,
/// or a Temporal Conflict, which carries none.
fn flush_failed(error: &parallax::Error) -> bool {
    error.as_write_effect().is_some() || error.as_temporal_conflict().is_some()
}

/// Runs a group's step `step` in its transaction: a read, whose roots later
/// writes may settle against, or writes against what the group holds.
async fn perform(
    tx: &TxnContext,
    step: usize,
    command: Command,
    evidence: &Mutex<Evidence>,
) -> Result<Answer, Halt> {
    match command {
        Command::Find(target, query, delivery) => {
            let roots = match delivery.read(tx, *query).await.and_then(Delivered::nodes) {
                Ok(roots) => roots,
                Err(error) if flush_failed(&error) => return Err(Halt::Flush(error)),
                Err(error) => return Err(Halt::Broken(format!("{error} ({})", error.code()))),
            };
            evidence.lock().await.read(step, &target, &roots)?;
            Ok(Some(roots).into())
        }
        Command::Write(writes) => {
            let mut evidence = evidence.lock().await;
            let mut refused = Vec::new();
            writes::submit_each(tx, step, &writes, &mut evidence, &mut |at, code| {
                refused.push((at, code));
            })
            .await
            .map_err(|failure| Halt::Broken(failure.to_string()))?;
            Ok(Answer {
                published: None,
                refused,
            })
        }
    }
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
            let query = source.and_then(|source| member(&steps[source], "objectQuery"));
            mutate(context, fields, query.map(target), read(source, published))?;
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
                .then(|| context.graph(target, &roots.iter().cloned().map(Ok).collect::<Vec<_>>()))
                .transpose()?;
            Ok((
                Some(context.rows(target, Some(query), roots.iter().cloned().map(Ok), true)?),
                graph,
            ))
        }
        _ => Ok((None, accessed.filter(|_| graphed))),
    }
}

/// The Transaction Instant step `index`'s unit runs at: for a group, its
/// first write entry's `at`, and for any other step its own first entry's.
fn instant(
    steps: &[JsonValue],
    labels: &[Option<String>],
    index: usize,
) -> Result<Option<Timestamp>, Unassembled> {
    let unit: Vec<&JsonValue> = match &labels[index] {
        Some(label) => steps
            .iter()
            .zip(labels)
            .filter(|(_, step)| step.as_deref() == Some(label))
            .map(|(step, _)| step)
            .collect(),
        None => vec![&steps[index]],
    };
    let first = unit
        .into_iter()
        .find_map(|step| match member(step, "write") {
            Some(JsonValue::Sequence(entries)) => entries.first(),
            _ => None,
        });
    match first.and_then(|entry| member(entry, "at")) {
        None => Ok(None),
        Some(JsonValue::String(at)) => at
            .parse()
            .map(Some)
            .map_err(|_| format!("a write's at {at:?} is no instant")),
        Some(_) => Err("a write's at is not a string".to_owned()),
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

/// A `mutate` action: an edit of the row `source` published, a `target`
/// read's, assigning each member its `set` states as the write lane reads
/// a submitted row's, which changes no published value and reaches no
/// database. A `mutate` naming an earlier one edits that one's source,
/// since an edit holds its source rather than being a row to edit again;
/// one setting nothing is an edit with no assignment.
fn mutate(
    context: &Context<'_>,
    fields: &parallax_yaml_json::Mapping,
    target: Option<&str>,
    source: Option<&[Node<Wire>]>,
) -> Result<(), Unassembled> {
    let Some(node) = source.and_then(<[Node<Wire>]>::first) else {
        // The stand-in answers a find with no rows, so a compile has no row
        // to edit, and an edit emits nothing either way.
        return if context.offline() {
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
    let JsonValue::Mapping(row) = to_value(&before).map_err(|error| error.to_string())? else {
        return Err("a published row is no mapping".to_owned());
    };
    let concrete = concrete_of(context.entity(target.unwrap_or_default())?, &row)?;
    let assigned = set
        .into_iter()
        .flat_map(parallax_yaml_json::Mapping::iter)
        .map(|(name, literal)| {
            writes::assignment(concrete, name, literal).map(|input| (name, input))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let _edit = node.edit(|draft| {
        for (name, input) in assigned {
            draft.set(name, input);
        }
    });
    (node.to_wire() == before)
        .then_some(())
        .ok_or_else(|| "an edit changed the row it edits".to_owned())
}

/// What step `index` answers running `command`: alone, or in the group
/// its label among `labels` names, which `groups` holds once its first
/// step runs.
async fn answer(
    context: &Context<'_>,
    groups: &mut BTreeMap<String, Group>,
    (labels, index): (&[Option<String>], usize),
    fields: &parallax_yaml_json::Mapping,
    command: Command,
) -> Result<Answer, Failure> {
    let Some(label) = &labels[index] else {
        let rollback = matches!(fields.get("rollback"), Some(JsonValue::Bool(true)));
        return alone(context, index, command, rollback).await;
    };
    let last = labels[index + 1..]
        .iter()
        .all(|later| later.as_deref() != Some(label));
    let group = groups.entry(label.clone()).or_insert_with(|| {
        held(
            context.scoped.clone(),
            context.model.clone(),
            abandons(context, label),
        )
    });
    group.ask(label, index, command, last).await
}

/// The rows a step owns in `stepRows`, and the rows its value publishes:
/// a read's `rows` for both, and for a `mutate` the copy it derives from
/// the value of the step its `on` names, among `values`, which it owns
/// where it states `expectRows`. `read` is the read step its `on` denotes.
fn valued(
    context: &Context<'_>,
    fields: &parallax_yaml_json::Mapping,
    rows: Option<JsonValue>,
    read: Option<&JsonValue>,
    values: &[Option<JsonValue>],
) -> Result<(Option<JsonValue>, Option<JsonValue>), Unassembled> {
    let query = read.and_then(|read| member(read, "objectQuery"));
    match (fields.get("action"), query) {
        (Some(JsonValue::String(action)), Some(query)) if action == "mutate" => {
            let edited = on(fields)
                .and_then(|on| values.get(on))
                .and_then(Option::as_ref);
            let copy = derived(context, fields, edited, target(query))?;
            Ok((fields.get("expectRows").map(|_| copy.clone()), Some(copy)))
        }
        _ => Ok((rows.clone(), rows)),
    }
}

/// The Edited Copy a `mutate` derives from `source`, the rows the step its
/// `on` names publishes: the one row, each member its `set` assigns
/// replacing whole what the row publishes under that member's key; no row
/// where the source holds none, as a compile's stand-in answers.
fn derived(
    context: &Context<'_>,
    fields: &parallax_yaml_json::Mapping,
    source: Option<&JsonValue>,
    target: &str,
) -> Result<JsonValue, Unassembled> {
    let rows = match source {
        Some(JsonValue::Sequence(rows)) => rows.as_slice(),
        _ => &[],
    };
    let row = match rows {
        [] if context.offline() => return Ok(JsonValue::Sequence(Vec::new())),
        [JsonValue::Mapping(row)] => row,
        _ => {
            return Err(format!(
                "a mutate edits {} rows rather than one",
                rows.len()
            ));
        }
    };
    let concrete = concrete_of(context.entity(target)?, row)?;
    let set = match fields.get("set") {
        None => Vec::new(),
        Some(JsonValue::Mapping(set)) => set
            .iter()
            .map(|(name, literal)| {
                let field = concrete.fields().find(|field| field.name() == name);
                let field =
                    field.ok_or_else(|| format!("{} has no field {name}", concrete.identity()))?;
                Ok((column(field).to_owned(), literal.clone()))
            })
            .collect::<Result<_, Unassembled>>()?,
        Some(_) => return Err("a mutate's set is not a mapping".to_owned()),
    };
    let copy = Mapping::from_entries(row.iter().map(|(key, value)| {
        let assigned = set.iter().find(|(assigned, _)| assigned == key);
        (
            key.to_owned(),
            assigned.map_or(value, |(_, literal)| literal).clone(),
        )
    }))
    .map_err(|error| format!("a published row repeats a key: {error:?}"))?;
    Ok(JsonValue::Sequence(vec![JsonValue::Mapping(copy)]))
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
    for navigation in path.split('.') {
        let relationship = entity
            .relationship(navigation)
            .ok_or_else(|| format!("{} has no relationship {navigation}", entity.identity()))?;
        let many = super::reaches_many(relationship);
        fanned |= many;
        let mut next = Vec::new();
        for node in reached {
            let Some(JsonValue::Mapping(fields)) = node else {
                if !many {
                    next.push(None);
                }
                continue;
            };
            match fields.get(navigation) {
                None => {
                    return Err(format!(
                        "the read retained no {path}: it did not include {navigation}"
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
