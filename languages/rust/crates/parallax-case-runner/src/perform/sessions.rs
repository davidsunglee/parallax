//! Authored statements replayed on raw sessions of the shipped port, each a
//! task holding one connection and running the steps it is sent: an error
//! case's trigger on one autocommitted session, and a `when.concurrency`
//! choreography's rounds on two, each one transaction held from its first
//! round (`m-case-format` *Error cases*). They prove the port's isolation
//! levels, the locks its statements take and how it classifies a failure,
//! and nothing above the port.

use std::num::NonZeroUsize;
use std::time::Duration;

use parallax::{NeutralType, Value};
use parallax_core::{
    AccessMode, Bind, DatabaseAdapter, DatabaseError, DatabaseErrorKind, DatabasePort,
    IsolationLevel, PortConnection, PortError, ReadPolicy, ResourceReportSink, ResultSet,
    Statement, TransactionEnd, TransactionMode,
};
use parallax_fixture_db::{Parameter, TestDatabase};
use parallax_postgres::PostgresAdapter;
use parallax_yaml_json::JsonValue;
use tokio::sync::{mpsc, oneshot};
use tokio::time::{Instant, timeout};

use super::Failure;
use crate::case::{Authored, Case};
use crate::corpus::Unassembled;
use crate::json::{count, member, object, string};
use crate::observations::{Emission, Observations};
use crate::wire;

/// The lock-contention tuning each held session begins with, so a blocked
/// lock fails fast. The deadlock detector runs strictly before the lock-wait
/// budget lapses: Postgres arms both timers together when a statement starts
/// waiting, so a budget no longer than the detector's delay would report a
/// genuine deadlock as two lock-wait timeouts.
const TUNING: [&str; 2] = [
    "set local deadlock_timeout = '100ms'",
    "set local lock_timeout = '250ms'",
];

/// The lock-wait budget a blocking step's statement runs under, which
/// outlasts the rounds until its peer releases the lock.
const BLOCKING_TUNING: &str = "set local lock_timeout = '10s'";

/// How long a blocking step may take to be seen waiting, and then to finish,
/// which outlasts its budget so a wait no peer releases surfaces as that
/// statement's own lock-wait timeout.
const BLOCKING_BOUND: Duration = Duration::from_secs(12);

const POLL: Duration = Duration::from_millis(10);

/// How many sessions of the case's database wait for a lock, read over the
/// control connection.
const LOCK_WAITS: &str = "select count(*) from pg_stat_activity \
     where datname = current_database() and wait_event_type = 'Lock'";

const NODES: [&str; 2] = ["A", "B"];

impl Authored {
    fn emission(&self, pointer: String) -> Emission {
        Emission {
            pointer,
            purpose: None,
            sql: self.sql.clone(),
            binds: self.binds.clone(),
            call: None,
        }
    }

    /// The statement, each bind carried as the type the server declares its
    /// parameter, since authored SQL names no declaration, beside the type
    /// of each result column it reads.
    async fn typed(&self, database: &TestDatabase) -> Result<Typed, Unassembled> {
        let described = database
            .describe(&self.sql)
            .await
            .map_err(|error| format!("the server refuses {:?}: {error}", self.sql))?;
        if described.parameters.len() != self.binds.len() {
            return Err(format!(
                "{:?} binds {} values for {} parameters",
                self.sql,
                self.binds.len(),
                described.parameters.len()
            ));
        }
        let binds = described
            .parameters
            .iter()
            .zip(&self.binds)
            .map(|(declared, literal)| {
                bind(*declared, literal)
                    .ok_or_else(|| format!("{literal:?} binds no parameter of {:?}", self.sql))
            })
            .collect::<Result<_, _>>()?;
        Ok(Typed {
            statement: Statement::new(self.sql.clone(), binds),
            columns: described.columns,
        })
    }
}

/// The bind `literal` spells for a parameter of type `declared`. An instant
/// parameter takes an axis end, `infinity` included, as a bound, since an
/// authored statement names no axis.
fn bind(declared: Option<Parameter>, literal: &JsonValue) -> Option<Bind> {
    match (declared?, literal) {
        (Parameter::Scalar(NeutralType::Timestamp), literal)
            if !matches!(literal, JsonValue::Null) =>
        {
            wire::end(literal).map(Bind::TemporalBound)
        }
        (Parameter::Scalar(declared), literal) => parameter(declared, literal).map(Bind::Scalar),
        (Parameter::Array(NeutralType::Timestamp), JsonValue::Sequence(literals))
            if !literals
                .iter()
                .any(|literal| matches!(literal, JsonValue::Null)) =>
        {
            literals
                .iter()
                .map(wire::end)
                .collect::<Option<_>>()
                .map(Bind::TemporalBounds)
        }
        (Parameter::Array(element), JsonValue::Sequence(literals)) => literals
            .iter()
            .map(|literal| parameter(element, literal))
            .collect::<Option<_>>()
            .map(|values| Bind::Array(element, values)),
        (Parameter::Array(_), _) => None,
    }
}

/// The value `literal` spells for a parameter of type `declared`. A
/// server's numeric parameter declares no scale, so a numeric is read at
/// the scale its literal writes.
fn parameter(declared: NeutralType, literal: &JsonValue) -> Option<Value> {
    match (declared, literal) {
        (NeutralType::Numeric(_), JsonValue::String(text)) => text.parse().ok().map(Value::Numeric),
        (declared, literal) => wire::value(declared, literal),
    }
}

/// A statement ready for the port, and the columns its rows are read by.
#[derive(Debug, Clone)]
struct Typed {
    statement: Statement,
    columns: Vec<(String, Option<NeutralType>)>,
}

/// What a step asks of its session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// Statements whose last one's rows are observed.
    Read,
    /// Statements whose affected-row counts are observed.
    Write,
    /// Statements observed only for the failure one raises.
    Unobserved,
    /// The session's own commit.
    Commit,
}

/// What a step observed: how many of its statements completed, and of
/// those the rows a read step's last one answered or the count each of a
/// write step's affected.
#[derive(Debug, Default)]
struct Outcome {
    completed: usize,
    rows: Option<Vec<JsonValue>>,
    affected: Vec<u64>,
    raised: Option<DatabaseError>,
    waited: Option<bool>,
}

impl Outcome {
    /// How many of its statements the step presented, one that raised included.
    fn presented(&self) -> usize {
        self.completed + usize::from(self.raised.is_some())
    }

    fn report(&self) -> JsonValue {
        let rows = self
            .rows
            .clone()
            .map(|rows| ("rows", JsonValue::Sequence(rows)));
        let affected = (!self.affected.is_empty()).then(|| {
            (
                "affectedRows",
                JsonValue::Sequence(
                    self.affected
                        .iter()
                        .map(|rows| count(usize::try_from(*rows).unwrap_or(usize::MAX)))
                        .collect(),
                ),
            )
        });
        let raised = self.raised.as_ref().map(|raised| {
            let text = |text: Option<&str>| {
                text.map_or(JsonValue::Null, |text| JsonValue::String(text.to_owned()))
            };
            (
                "error",
                object([
                    (
                        "errorClass",
                        text(raised.kind().map(DatabaseErrorKind::name)),
                    ),
                    ("nativeCode", text(raised.native_code())),
                ]),
            )
        });
        let waited = self
            .waited
            .map(|waited| ("waited", JsonValue::Bool(waited)));
        object([rows, affected, raised, waited].into_iter().flatten())
    }
}

/// One step a session runs, and where it answers.
struct Job {
    kind: Kind,
    statements: Vec<Typed>,
    blocks: bool,
    reply: oneshot::Sender<Result<Outcome, Failure>>,
}

/// A task holding one connection, and the channel that sends it steps.
struct Session {
    jobs: mpsc::UnboundedSender<Job>,
    task: tokio::task::JoinHandle<()>,
}

impl Session {
    /// A session on a connection of `port`, held in one transaction begun
    /// at `isolation` and tuned for contention, or autocommitted where
    /// there is none.
    async fn open(
        port: &dyn DatabasePort,
        isolation: Option<IsolationLevel>,
    ) -> Result<Self, Failure> {
        let connection = port
            .login_source()
            .acquire(
                ReadPolicy::WriterOnly,
                isolation.map(|isolation| {
                    let access = AccessMode::ReadWrite;
                    TransactionMode { access, isolation }.into()
                }),
            )
            .await
            .map_err(|refused| failed(refused.failure.error))?
            .connection;
        if isolation.is_some() {
            for tuning in TUNING {
                connection
                    .execute_count(&Statement::new(tuning, Vec::new()))
                    .await
                    .map_err(failed)?;
            }
        }
        let (jobs, received) = mpsc::unbounded_channel();
        let task = tokio::task::spawn_local(serve(connection, received));
        Ok(Self { jobs, task })
    }

    fn send(&self, kind: Kind, statements: Vec<Typed>, blocks: bool) -> Pending {
        let (reply, answer) = oneshot::channel();
        let _ = self.jobs.send(Job {
            kind,
            statements,
            blocks,
            reply,
        });
        answer
    }

    /// Ends the session, rolling back what it still holds.
    async fn close(self) {
        drop(self.jobs);
        let _ = self.task.await;
    }
}

type Pending = oneshot::Receiver<Result<Outcome, Failure>>;

fn failed(error: PortError) -> Failure {
    Failure::Parallax(error.into())
}

/// Runs each step sent until the channel closes, then rolls back the
/// transaction the connection still holds and releases it.
async fn serve(connection: Box<dyn PortConnection>, mut jobs: mpsc::UnboundedReceiver<Job>) {
    let mut connection = Some(connection);
    while let Some(job) = jobs.recv().await {
        let outcome = match (job.kind, connection.take()) {
            (_, None) => Err(Failure::Case("a step follows its node's commit".to_owned())),
            (Kind::Commit, Some(held)) => match held.finish(TransactionEnd::Commit).await.result {
                Ok(()) => Ok(Outcome::default()),
                Err(PortError::Database(raised)) => Ok(Outcome {
                    raised: Some(raised),
                    ..Outcome::default()
                }),
                Err(error) => Err(failed(error)),
            },
            (kind, Some(held)) => {
                let outcome = run(held.as_ref(), kind, &job.statements, job.blocks).await;
                connection = Some(held);
                outcome
            }
        };
        let _ = job.reply.send(outcome);
    }
    if let Some(held) = connection {
        let _ = held.finish(TransactionEnd::Rollback).await;
    }
}

/// Runs `statements` in order on `connection` until one raises, under the
/// lifted lock-wait budget where the step `blocks`.
async fn run(
    connection: &dyn PortConnection,
    kind: Kind,
    statements: &[Typed],
    blocks: bool,
) -> Result<Outcome, Failure> {
    if blocks {
        connection
            .execute_count(&Statement::new(BLOCKING_TUNING, Vec::new()))
            .await
            .map_err(failed)?;
    }
    let mut outcome = Outcome::default();
    for typed in statements {
        let ran = match kind {
            Kind::Read => match connection.execute_rows(&typed.statement).await {
                Ok(rows) => {
                    outcome.rows = Some(rows_of(&typed.columns, rows.as_ref())?);
                    Ok(())
                }
                Err(error) => Err(error),
            },
            Kind::Write => connection
                .execute_count(&typed.statement)
                .await
                .map(|rows| outcome.affected.push(rows)),
            Kind::Unobserved | Kind::Commit => {
                connection.execute_count(&typed.statement).await.map(drop)
            }
        };
        match ran {
            Ok(()) => outcome.completed += 1,
            Err(PortError::Database(raised)) => {
                outcome.raised = Some(raised);
                break;
            }
            Err(error) => return Err(failed(error)),
        }
    }
    Ok(outcome)
}

/// Each row of `rows` keyed by the name of the column each cell is read
/// from, as the type the server declares it.
fn rows_of(
    columns: &[(String, Option<NeutralType>)],
    rows: &dyn ResultSet,
) -> Result<Vec<JsonValue>, Failure> {
    (0..rows.len())
        .map(|index| {
            let row = rows.row(index);
            columns
                .iter()
                .enumerate()
                .map(|(column, (name, declared))| {
                    let declared = declared
                        .ok_or_else(|| format!("no Neutral Type reads the column {name}"))?;
                    let literal = match declared {
                        NeutralType::Timestamp => row
                            .temporal_bound(column)
                            .map(|end| end.map_or(JsonValue::Null, wire::bound)),
                        declared => row
                            .value(column, declared)
                            .map(|value| wire::literal(&value)),
                    }
                    .map_err(|error| failed(PortError::Cell(error)))?;
                    Ok((name.clone(), literal))
                })
                .collect::<Result<Vec<_>, Failure>>()
                .map(object)
        })
        .collect()
}

/// An error case's authored trigger, which it states in `then.statements`.
pub(crate) fn trigger_statements(case: &Case) -> Result<Vec<Authored>, Unassembled> {
    match case.then().get("statements") {
        Some(JsonValue::Sequence(statements)) if !statements.is_empty() => {
            statements.iter().map(Authored::read).collect()
        }
        _ => Err("the error case authors no trigger".to_owned()),
    }
}

pub(crate) fn trigger_emissions(statements: &[Authored]) -> Vec<Emission> {
    statements
        .iter()
        .enumerate()
        .map(|(index, statement)| statement.emission(format!("/then/statements/{index}")))
        .collect()
}

/// A single-connection error case: its authored trigger run on one
/// autocommitted session, whose final statement must raise a classified
/// failure.
pub(crate) async fn trigger(case: &Case, database: &TestDatabase) -> Result<Observations, Failure> {
    let statements = trigger_statements(case)?;
    let mut typed = Vec::new();
    for statement in &statements {
        typed.push(statement.typed(database).await?);
    }
    let port = open(database).await?;
    let session = Session::open(port.as_ref(), None).await?;
    let answer = session.send(Kind::Unobserved, typed, false).await;
    session.close().await;
    port.close();
    let outcome = answer.unwrap_or_else(|_| Err(ended()))?;
    let raised = outcome
        .raised
        .as_ref()
        .ok_or_else(|| "the final trigger statement did not raise".to_owned())?;
    let index = outcome.completed;
    if outcome.presented() < statements.len() {
        return Err(Failure::Case(format!(
            "trigger statement {index} failed before the final statement: {raised}"
        )));
    }
    let (Some(kind), Some(native)) = (raised.kind(), raised.native_code()) else {
        return Err(Failure::Case(format!(
            "the trigger raised an unclassified failure: {raised}"
        )));
    };
    Ok(Observations::new(
        trigger_emissions(&statements),
        [
            ("errorClass", string(kind.name())),
            ("nativeCode", string(native)),
            ("databaseCalls", count(outcome.presented())),
        ],
    ))
}

async fn open(database: &TestDatabase) -> Result<Box<dyn DatabasePort>, Failure> {
    PostgresAdapter::builder(database.endpoint())
        .build()
        .open(NonZeroUsize::MIN, ResourceReportSink::inert())
        .await
        .map_err(failed)
}

/// The isolation level a new session of `database` defaults to, as a case
/// spells one.
pub(crate) async fn default_isolation(database: &TestDatabase) -> Result<JsonValue, Failure> {
    let port = open(database).await?;
    let session = Session::open(port.as_ref(), None).await?;
    let setting = Typed {
        statement: Statement::new(
            "select replace(current_setting('default_transaction_isolation'), ' ', '-')",
            Vec::new(),
        ),
        columns: vec![("level".to_owned(), Some(NeutralType::String))],
    };
    let answer = session.send(Kind::Read, vec![setting], false).await;
    session.close().await;
    port.close();
    let outcome = answer.unwrap_or_else(|_| Err(ended()))?;
    let rows = outcome.rows.unwrap_or_default();
    let level = rows.first().and_then(|row| member(row, "level"));
    level
        .cloned()
        .ok_or_else(|| Failure::Case("no session answers its isolation level".to_owned()))
}

/// One node's step in one round.
struct Step {
    kind: Kind,
    statements: Vec<Authored>,
    blocks: bool,
}

/// A round: the step each present node runs, in node order.
type Round = Vec<(usize, Step)>;

/// What a round's steps observed, each beside its node.
type Outcomes = Vec<(usize, Outcome)>;

/// The rounds `when.concurrency` choreographs.
fn rounds(case: &Case) -> Result<Vec<Round>, Unassembled> {
    let rounds = match case.when().get("concurrency") {
        Some(JsonValue::Mapping(concurrency)) => match concurrency.get("rounds") {
            Some(JsonValue::Sequence(rounds)) => rounds,
            _ => return Err("the choreography authors no rounds".to_owned()),
        },
        _ => return Err("the case authors no choreography".to_owned()),
    };
    rounds
        .iter()
        .map(|round| {
            let JsonValue::Mapping(round) = round else {
                return Err("a round is not a mapping".to_owned());
            };
            NODES
                .iter()
                .enumerate()
                .filter_map(|(node, label)| round.get(label).map(|step| (node, step)))
                .map(|(node, step)| Ok((node, self::step(step)?)))
                .collect()
        })
        .collect()
}

fn step(step: &JsonValue) -> Result<Step, Unassembled> {
    let JsonValue::Mapping(step) = step else {
        return Err("a node's step is not a mapping".to_owned());
    };
    let kind = match step.get("kind") {
        None => Kind::Unobserved,
        Some(JsonValue::String(kind)) if kind == "read" => Kind::Read,
        Some(JsonValue::String(kind)) if kind == "write" => Kind::Write,
        Some(JsonValue::String(kind)) if kind == "commit" => Kind::Commit,
        Some(kind) => return Err(format!("no step kind is spelled {kind:?}")),
    };
    let statements = match step.get("statements") {
        None => Vec::new(),
        Some(JsonValue::Sequence(entries)) => entries
            .iter()
            .map(Authored::read)
            .collect::<Result<_, _>>()?,
        Some(_) => return Err("a step's statements are not a list".to_owned()),
    };
    Ok(Step {
        kind,
        statements,
        blocks: matches!(step.get("blocks"), Some(JsonValue::Bool(true))),
    })
}

/// The first round whose blocking step a peer statement could wait beside:
/// the lock-wait view is the database's, so a blocking step waits alone.
fn crowded(rounds: &[Round]) -> Option<usize> {
    let mut outstanding = [false; NODES.len()];
    rounds.iter().enumerate().find_map(|(index, round)| {
        for (node, _) in round {
            outstanding[*node] = false;
        }
        let crowded = round.iter().any(|(_, step)| {
            step.blocks && (round.len() > 1 || outstanding.iter().any(|waiting| *waiting))
        });
        for (node, step) in round {
            outstanding[*node] |= step.blocks;
        }
        crowded.then_some(index)
    })
}

/// A blocking step of round `round`, and whether it was seen waiting.
struct Blocked {
    round: usize,
    waited: bool,
    answer: Answer,
}

/// A blocking step's outcome: still to come, or in.
enum Answer {
    Running(Pending),
    Finished(Result<Outcome, Failure>),
}

/// A two-session choreography: each node one transaction held at the level
/// `isolation`, every round's steps run together and the next round begun
/// once each has answered, but for a blocking step, whose round ends once
/// the server reports it waiting and whose outcome its node's next step,
/// or the choreography's end, waits for. What it observes is each step's
/// outcome by round and node, and the tables the case states once both
/// sessions have ended.
pub(crate) async fn replay(
    case: &Case,
    database: &TestDatabase,
    isolation: IsolationLevel,
) -> Result<Observations, Failure> {
    let rounds = rounds(case)?;
    if let Some(round) = crowded(&rounds) {
        return Err(Failure::Case(format!(
            "round {round}: a blocking step must wait alone"
        )));
    }
    let mut typed = Vec::new();
    for round in &rounds {
        let mut steps = Vec::new();
        for (_, step) in round {
            let mut statements = Vec::new();
            for statement in &step.statements {
                statements.push(statement.typed(database).await?);
            }
            steps.push(statements);
        }
        typed.push(steps);
    }
    let port = open(database).await?;
    let mut sessions = Vec::new();
    for _ in NODES {
        sessions.push(Session::open(port.as_ref(), Some(isolation)).await?);
    }
    let observed = choreograph(database, &rounds, typed, &sessions).await;
    for session in sessions {
        session.close().await;
    }
    port.close();
    let outcomes = observed?;
    let presented = emissions(&rounds, &outcomes);
    let calls = count(presented.len());
    let reported = outcomes.iter().map(|round| {
        let round = round.iter();
        object(round.map(|(node, outcome)| (NODES[*node], outcome.report())))
    });
    let reported = JsonValue::Sequence(reported.collect());
    Ok(Observations::new(
        presented,
        [("rounds", reported), ("databaseCalls", calls)],
    ))
}

/// Runs `rounds`, whose statements `typed` holds ready, on `sessions`: each
/// round's outcomes, by node.
async fn choreograph(
    database: &TestDatabase,
    rounds: &[Round],
    typed: Vec<Vec<Vec<Typed>>>,
    sessions: &[Session],
) -> Result<Vec<Outcomes>, Failure> {
    let mut outcomes: Vec<Outcomes> = rounds.iter().map(|_| Vec::new()).collect();
    let mut blocked: [Option<Blocked>; NODES.len()] = [None, None];
    for (index, (round, statements)) in rounds.iter().zip(typed).enumerate() {
        let mut answers = Vec::new();
        for ((node, step), statements) in round.iter().zip(statements) {
            if let Some(waiting) = blocked[*node].take() {
                finish(waiting, *node, &mut outcomes).await?;
            }
            if step.kind == Kind::Commit && raised(&outcomes, *node) {
                // The database aborted the node's transaction when it
                // raised, so the transaction holds nothing to commit.
                continue;
            }
            let answer = sessions[*node].send(step.kind, statements, step.blocks);
            if step.blocks {
                blocked[*node] = Some(waiting(database, index, answer).await);
            } else {
                answers.push((*node, answer));
            }
        }
        for (node, answer) in answers {
            outcomes[index].push((node, answered(answer).await?));
        }
    }
    for (node, waiting) in blocked.into_iter().enumerate() {
        if let Some(waiting) = waiting {
            finish(waiting, node, &mut outcomes).await?;
        }
    }
    Ok(outcomes
        .into_iter()
        .map(|mut round| {
            round.sort_by_key(|(node, _)| *node);
            round
        })
        .collect())
}

/// Whether a step of node `node` has raised.
fn raised(outcomes: &[Outcomes], node: usize) -> bool {
    outcomes
        .iter()
        .flatten()
        .any(|(at, outcome)| *at == node && outcome.raised.is_some())
}

/// Waits for a blocking step of round `round` until the server reports a
/// session of the case's database waiting for a lock, the statement
/// finishes, or the bound passes.
async fn waiting(database: &TestDatabase, round: usize, mut answer: Pending) -> Blocked {
    let deadline = Instant::now() + BLOCKING_BOUND;
    while Instant::now() < deadline {
        let waits = database.query(LOCK_WAITS).await;
        if waits.first().and_then(|row| row.first()) != Some(&Some("0".to_owned())) {
            return Blocked {
                round,
                waited: true,
                answer: Answer::Running(answer),
            };
        }
        if let Ok(finished) = timeout(POLL, &mut answer).await {
            return Blocked {
                round,
                waited: false,
                answer: Answer::Finished(finished.unwrap_or_else(|_| Err(ended()))),
            };
        }
    }
    Blocked {
        round,
        waited: false,
        answer: Answer::Running(answer),
    }
}

/// Records the outcome of node `node`'s blocking step once it finishes.
async fn finish(blocked: Blocked, node: usize, outcomes: &mut [Outcomes]) -> Result<(), Failure> {
    let outcome = match blocked.answer {
        Answer::Finished(outcome) => outcome,
        Answer::Running(answer) => timeout(BLOCKING_BOUND, answer)
            .await
            .map_err(|_| {
                format!(
                    "round {}: a blocking step never finished, since no peer step released \
                     its lock",
                    blocked.round
                )
            })?
            .unwrap_or_else(|_| Err(ended())),
    }?;
    outcomes[blocked.round].push((
        node,
        Outcome {
            waited: Some(blocked.waited),
            ..outcome
        },
    ));
    Ok(())
}

fn ended() -> Failure {
    Failure::Case("a node's session ended before its step answered".to_owned())
}

async fn answered(answer: Pending) -> Result<Outcome, Failure> {
    answer.await.unwrap_or_else(|_| Err(ended()))
}

/// The statements every step of `rounds` presented on the way to `outcomes`,
/// each under its case pointer.
fn emissions(rounds: &[Round], outcomes: &[Outcomes]) -> Vec<Emission> {
    rounds
        .iter()
        .zip(outcomes)
        .enumerate()
        .flat_map(|(index, (round, outcomes))| {
            round.iter().flat_map(move |(node, step)| {
                let outcome = outcomes.iter().find(|(at, _)| at == node);
                let presented = outcome.map_or(0, |(_, outcome)| outcome.presented());
                step.statements
                    .iter()
                    .take(presented)
                    .enumerate()
                    .map(move |(at, statement)| {
                        statement.emission(format!(
                            "/when/concurrency/rounds/{index}/{}/statements/{at}",
                            NODES[*node]
                        ))
                    })
            })
        })
        .collect()
}

#[cfg(test)]
mod tests;
