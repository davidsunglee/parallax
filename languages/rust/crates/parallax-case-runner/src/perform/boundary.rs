//! A boundary case: its actions performed in one transaction through the public
//! API, in the order stated, and what that transaction then left stored.
//!
//! A Rust function joins a transaction by taking its context, which carries the
//! actor, mode and options the transaction was opened with. A join is therefore
//! performed only where it states no selection. A case whose join states one, be it
//! what its transaction already has, or that states the lifecycle of a joined
//! invocation, has no call to make.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use parallax::{DomainModel, EntityMetadata, Numeric, TransactionContext, TransactionError, Value};
use parallax_core::AccessMode;
use parallax_yaml_json::{JsonValue, Mapping};

use super::Failure;
use super::read::{Delivery, Reader};
use super::sessions;
use super::write_sequence::{Evidence, Mutation, Write, key, submit};
use crate::api_calls::objects::{Object, default_transaction_time};
use crate::api_calls::{ApiCalls, ReadCall};
use crate::case::Case;
use crate::corpus::{self, Unassembled};
use crate::json::{count, mapping, member, object, on_postgres, only, sequence, string, text};
use crate::observations::lifecycle::{Call, Ledger};
use crate::observations::{Emission, Observations};
use crate::set_up::fault::Fault;
use crate::set_up::options::Options;
use crate::set_up::{SetUpCase, Store};
use crate::wire;

/// The row a boundary's `read` and `amend` actions address, which no case
/// states: one its model starts with, whose amount each amendment raises.
pub(crate) struct Target {
    model: &'static str,
    entity: &'static str,
    /// The attribute an amendment raises.
    pub(crate) amount: &'static str,
    /// What the attribute starts at, in hundredths.
    started: i128,
}

/// The key of the row each target is.
const TARGET_KEY: i64 = 2;

/// What an amendment adds, in hundredths.
const RAISE: i128 = 100;

const TARGETS: [Target; 2] = [
    Target {
        model: "models/account.yaml",
        entity: "parallax.compatibility.Account",
        amount: "balance",
        started: 25_000,
    },
    Target {
        model: "models/balance.yaml",
        entity: "parallax.compatibility.Balance",
        amount: "value",
        started: 20_000,
    },
];

impl Target {
    /// The target of `case`, whose model declares one.
    pub(crate) fn of(case: &Case) -> Result<&'static Self, Unassembled> {
        let model = case.model_path().unwrap_or_default();
        let mut targets = TARGETS.iter();
        targets
            .find(|target| target.model == model)
            .ok_or_else(|| format!("{model} has no row for a boundary to read"))
    }

    pub(crate) fn entity<'m>(
        &self,
        model: &'m DomainModel,
    ) -> Result<EntityMetadata<'m>, Unassembled> {
        corpus::entity(model, self.entity)
    }

    /// The literal of the target's key.
    pub(crate) fn key() -> JsonValue {
        wire::literal(&Value::Int64(TARGET_KEY))
    }

    /// The literal of the amount after `amendments`.
    pub(crate) fn after(&self, amendments: i128) -> JsonValue {
        amount(self.started + amendments * RAISE)
    }

    /// The Object Query that reads the target, its latest milestone where it
    /// has any.
    fn query(&self, model: &DomainModel) -> Result<JsonValue, Unassembled> {
        let entity = self.entity(model)?;
        let path = format!("{}.{}", self.entity, key(entity)?.name());
        let keyed = object([("path", string(path)), ("value", Self::key())]);
        let latest = default_transaction_time(entity);
        let temporal = latest.map(|latest| ("temporal", object([latest])));
        let query = [
            ("target", string(self.entity)),
            ("predicate", object([("eq", keyed)])),
        ];
        Ok(object(query.into_iter().chain(temporal)))
    }

    /// The amount `read`, the target as a read answered it, holds, in
    /// hundredths.
    fn held(&self, read: &dyn Object) -> Result<i128, Unassembled> {
        let held = match read.to_wire().get(self.amount) {
            Some(Value::Numeric(held)) => held.rescaled(2),
            _ => None,
        };
        held.and_then(|held| held.coefficient_i128())
            .ok_or_else(|| format!("the {} read holds no {}", self.entity, self.amount))
    }
}

/// The literal of `hundredths`.
fn amount(hundredths: i128) -> JsonValue {
    wire::literal(&Value::Numeric(Numeric::from_i128(hundredths, 2)))
}

/// What a join may state of the transaction it selects.
const SELECTORS: [&str; 6] = [
    "actorIdentity",
    "databaseAuthorization",
    "accessMode",
    "retry",
    "concurrency",
    "isolation",
];

/// One action of a boundary's body.
enum Action<'c> {
    Read,
    Amend,
    /// The rest of the body run by a function that takes the transaction's
    /// context.
    Join,
    Allocate,
    /// An insertion of a row stating these members beside its key.
    Insert(&'c Mapping),
}

/// How a boundary ends.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Outcome {
    Committed,
    /// The body fails once its actions are performed.
    Aborted,
    /// The case's fault ends it, in the outcome of this name.
    Faulted(&'static str),
}

impl Outcome {
    /// The outcome `case`, whose fault is `fault`, states on Postgres, where a
    /// boundary taking `options` can end in it. No fault leaves a body to abort of
    /// its own accord.
    pub(crate) fn of(
        case: &Case,
        fault: Option<Fault>,
        options: &Options,
    ) -> Result<Self, Unassembled> {
        let policy = options.resolved().retry_policy();
        let stated = text(case.then().get("outcome").and_then(on_postgres));
        let outcome = match (stated, fault) {
            ("", _) => return Err("the case states no outcome on postgres".to_owned()),
            ("committed", None) => Some(Self::Committed),
            ("committed", Some(fault)) => fault.admits_commit(policy).then_some(Self::Committed),
            ("aborted", None) => Some(Self::Aborted),
            (stated, fault) => fault
                .and_then(Fault::outcome)
                .filter(|ended| *ended == stated)
                .map(Self::Faulted),
        };
        outcome.ok_or_else(|| {
            let under = fault.map_or("without a fault", |_| "under the case's fault");
            format!("no boundary Rust opens {under} ends in {stated}")
        })
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Committed => "committed",
            Self::Aborted => "aborted",
            Self::Faulted(outcome) => outcome,
        }
    }
}

/// A boundary a case states and Rust performs whole.
pub(crate) struct Boundary<'c> {
    actions: Vec<Action<'c>>,
    fault: Option<Fault>,
    outcome: Outcome,
}

impl<'c> Boundary<'c> {
    /// The boundary `case` states, which takes `options`.
    pub(crate) fn of(case: &'c Case, options: &Options) -> Result<Self, Unassembled> {
        let given = ["databaseOptions", "sessionDefault", "fault"];
        only(case.given(), &given, "given")?;
        let when = ["boundary", "uow", "actorIdentity", "databaseAuthorization"];
        only(case.when(), &when, "when")?;
        let mut actions = Vec::new();
        let mut answered = false;
        for step in sequence(case.when().get("boundary")) {
            let action = Action::of(step)?;
            match action {
                Action::Read => answered = true,
                Action::Amend if !std::mem::take(&mut answered) => {
                    return Err("an amend follows no read of the object it edits".to_owned());
                }
                _ => {}
            }
            actions.push(action);
        }
        if actions.is_empty() {
            return Err("the case authors no boundary".to_owned());
        }
        if sequence(case.then().get("executionLifecycle").and_then(roots))
            .iter()
            .any(joins)
        {
            return Err(
                "passing a context opens no joined invocation, whose lifecycle the case states"
                    .to_owned(),
            );
        }
        let fault = Fault::of(case)?;
        let outcome = Outcome::of(case, fault, options)?;
        Ok(Self {
            actions,
            fault,
            outcome,
        })
    }

    /// Whether `failure` is what the case has its fault end the boundary in. One
    /// under a fault that the boundary outlasts is a failure of the run.
    fn ends_in(&self, failure: &Failure) -> bool {
        match (self.outcome, self.fault, failure) {
            (Outcome::Faulted(_), Some(fault), Failure::Parallax(error)) => fault.raised(error),
            _ => false,
        }
    }

    /// The Object Query of each reading step, by its index.
    pub(crate) fn stated_reads(
        &self,
        case: &Case,
    ) -> Result<BTreeMap<usize, JsonValue>, Unassembled> {
        let actions = self.actions.iter().enumerate();
        let mut reads = actions
            .filter(|(_, action)| matches!(action, Action::Read))
            .map(|(step, _)| step);
        let Some(first) = reads.next() else {
            return Ok(BTreeMap::new());
        };
        let query = Target::of(case)?.query(case.model()?)?;
        let mut stated: BTreeMap<_, _> = reads.map(|step| (step, query.clone())).collect();
        stated.insert(first, query);
        Ok(stated)
    }

    /// The entity of `model` the boundary allocates a key of, if of any.
    pub(crate) fn allocated<'m>(
        &self,
        model: &'m DomainModel,
    ) -> Result<Option<EntityMetadata<'m>>, Unassembled> {
        let mut actions = self.actions.iter();
        let allocates = actions.any(|action| matches!(action, Action::Allocate));
        allocates.then(|| sequenced(model)).transpose()
    }

    fn inserts(&self) -> bool {
        let mut actions = self.actions.iter();
        actions.any(|action| matches!(action, Action::Insert(_)))
    }
}

/// The roots of the lifecycle `stated`.
fn roots(stated: &JsonValue) -> Option<&JsonValue> {
    member(stated, "roots")
}

/// Whether an invocation of `root` joins another.
fn joins(root: &JsonValue) -> bool {
    sequence(member(root, "events")).iter().any(|event| {
        let started = member(event, "transactionInvocationStarted");
        text(started.and_then(|started| member(started, "invocation"))) == "joined"
    })
}

impl<'c> Action<'c> {
    /// The action `step` states.
    fn of(step: &'c JsonValue) -> Result<Self, Unassembled> {
        let JsonValue::Mapping(step) = step else {
            return Err("a boundary step is not a mapping".to_owned());
        };
        let (action, members): (_, &[&str]) = match text(step.get("action")) {
            "read" => (Self::Read, &[]),
            "amend" => (Self::Amend, &[]),
            "allocate" => (Self::Allocate, &[]),
            "insert" => match step.get("row") {
                Some(JsonValue::Mapping(row)) => (Self::Insert(row), &["row"]),
                _ => return Err("an insert step states no row".to_owned()),
            },
            "join" => {
                if let Some(selected) = SELECTORS.iter().find(|name| step.get(name).is_some()) {
                    return Err(format!(
                        "passing a context selects no {selected}, which a join states"
                    ));
                }
                (Self::Join, &[])
            }
            action => return Err(format!("no boundary action is spelled {action:?}")),
        };
        let stated = [&["action", "note"], members].concat();
        only(step, &stated, "a boundary step")?;
        Ok(action)
    }
}

/// What a boundary's body saw, over every attempt that ran it.
#[derive(Default)]
struct Seen {
    /// How many times it ran.
    runs: usize,
    /// The amount each read answered.
    reads: Vec<JsonValue>,
    /// Each key allocated.
    keys: Vec<JsonValue>,
}

/// How a transaction ended in an error.
enum Ended {
    /// The body failed as its case has it fail.
    Aborted,
    /// What the body runs on failed, or it could not be performed.
    Failed(Failure),
}

impl<F: Into<Failure>> From<F> for Ended {
    fn from(failure: F) -> Self {
        Self::Failed(failure.into())
    }
}

impl TransactionError for Ended {
    fn parallax_error(&self) -> Option<&parallax::Error> {
        match self {
            Self::Aborted => None,
            Self::Failed(failure) => failure.parallax_error(),
        }
    }
}

pub(crate) async fn run(set_up: &SetUpCase<'_>, calls: &ApiCalls) -> Result<Observations, Failure> {
    let case = set_up.case;
    let boundary = Boundary::of(case, &set_up.options)?;
    let Store::Live(database) = &set_up.store else {
        return Err(Failure::Case("a boundary needs a database".to_owned()));
    };
    let queries = boundary.stated_reads(case)?;
    let body = Body {
        set_up,
        calls,
        reads: calls.reads(queries.keys().copied())?,
        queries,
        seen: RefCell::default(),
    };
    let snapshot = async || {
        if boundary.inserts() {
            // Graded by the tables the case states.
            return Ok(None);
        }
        set_up.stored().await
    };
    let before = snapshot().await?;
    let scoped = &set_up.scoped;
    let ended = match set_up.options.transaction() {
        Some(AccessMode::ReadOnly) => {
            let read = async |tx: &_| body.run(Reader::ReadOnly(tx), &boundary).await;
            scoped.read_only(read).await
        }
        Some(AccessMode::ReadWrite) | None => {
            let write = async |tx: &_| body.run(Reader::Writable(tx), &boundary).await;
            scoped.transact(write).await
        }
    };
    let outcome = match ended {
        Ok(()) => Outcome::Committed,
        Err(Ended::Aborted) => Outcome::Aborted,
        Err(Ended::Failed(failure)) if boundary.ends_in(&failure) => boundary.outcome,
        Err(Ended::Failed(failure)) => return Err(failure),
    };
    let seen = body.seen.into_inner();
    let presented = set_up.ledger.since(0);
    let after = snapshot().await?;

    let emissions = presented.iter().map(|call| Emission::of("/boundary", call));
    let observations = Observations::new(
        emissions.collect(),
        [
            ("outcome", string(outcome.name())),
            ("attempts", attempts(&set_up.ledger, &presented)),
            ("databaseCalls", count(presented.len())),
            ("runs", count(seen.runs)),
            ("reads", JsonValue::Sequence(seen.reads)),
            ("keys", JsonValue::Sequence(seen.keys)),
        ],
    );
    let observations = match (before, after) {
        (Some(before), Some(after)) => observations
            .with("removed", less(&before, &after))
            .with("added", less(&after, &before)),
        _ => observations,
    };
    let observations = match set_up.table_state().await? {
        Some(state) => observations.with("tableState", state),
        None => observations,
    };
    if case.given().get("sessionDefault").is_none() {
        return Ok(observations);
    }
    let default = sessions::default_isolation(database).await?;
    Ok(observations.with("sessionDefault", default))
}

/// How each attempt of `ledger` ended, and how many of `calls` it made, so
/// that a call made outside every attempt is counted in none.
fn attempts(ledger: &Ledger, calls: &[Call]) -> JsonValue {
    let attempts = ledger.attempts().into_iter().map(|attempt| {
        let made = calls.iter().filter(|call| call.attempt == Some(attempt));
        let ended = ledger.outcome(attempt).map_or(JsonValue::Null, string);
        object([("outcome", ended), ("databaseCalls", count(made.count()))])
    });
    JsonValue::Sequence(attempts.collect())
}

/// Each row of the tables `stored` that `other` does not hold.
fn less(stored: &JsonValue, other: &JsonValue) -> JsonValue {
    let JsonValue::Mapping(tables) = stored else {
        unreachable!("a store is read back by table");
    };
    let rows = tables.iter().flat_map(|(table, rows)| {
        let held = sequence(member(other, table));
        let rows = sequence(Some(rows)).iter();
        rows.filter(|row| !held.contains(row)).cloned()
    });
    JsonValue::Sequence(rows.collect())
}

/// What performs the actions of a boundary.
struct Body<'b> {
    set_up: &'b SetUpCase<'b>,
    calls: &'b ApiCalls,
    reads: BTreeMap<usize, Rc<dyn ReadCall>>,
    queries: BTreeMap<usize, JsonValue>,
    seen: RefCell<Seen>,
}

/// What one attempt of a body holds from one action to the next.
struct Held {
    evidence: Evidence,
    /// The amount the latest read answered, in hundredths.
    amount: i128,
    /// The key allocated last.
    key: Option<JsonValue>,
}

impl Body<'_> {
    /// Performs every action of `boundary` through `context`, then ends as the
    /// case has the body end.
    async fn run(&self, context: Reader<'_>, boundary: &Boundary<'_>) -> Result<(), Ended> {
        self.seen.borrow_mut().runs += 1;
        let mut held = Held {
            evidence: Evidence::new(self.set_up.model.clone(), self.calls.writers()),
            amount: 0,
            key: None,
        };
        self.perform(context, 0, &boundary.actions, &mut held)
            .await?;
        match boundary.outcome {
            Outcome::Committed | Outcome::Faulted(_) => Ok(()),
            Outcome::Aborted => Err(Ended::Aborted),
        }
    }

    /// Performs `actions`, the first of them the step at the index `first`.
    async fn perform(
        &self,
        context: Reader<'_>,
        first: usize,
        actions: &[Action<'_>],
        held: &mut Held,
    ) -> Result<(), Failure> {
        for (index, action) in actions.iter().enumerate() {
            let step = first + index;
            match action {
                Action::Read => self.read(context, step, held).await?,
                Action::Amend => self.amend(writable(context)?, step, held).await?,
                Action::Allocate => self.allocate(writable(context)?, held).await?,
                Action::Insert(row) => self.insert(writable(context)?, step, row, held).await?,
                Action::Join => {
                    let joined = &actions[index + 1..];
                    return Box::pin(self.perform(context, step + 1, joined, held)).await;
                }
            }
        }
        Ok(())
    }

    async fn read(&self, context: Reader<'_>, step: usize, held: &mut Held) -> Result<(), Failure> {
        let (Some(call), Some(query)) = (self.reads.get(&step), self.queries.get(&step)) else {
            return Err(Failure::Case(format!("no call makes the read of {step}")));
        };
        let answered = call
            .deliver(query, context, Delivery::Whole, self.calls.writers())
            .await?
            .answered()?;
        let [read] = &answered[..] else {
            let answered = answered.len();
            return Err(Failure::Case(format!(
                "a boundary's read answers {answered} objects, not one"
            )));
        };
        let target = Target::of(self.set_up.case)?;
        held.amount = target.held(read.as_ref())?;
        self.seen.borrow_mut().reads.push(amount(held.amount));
        held.evidence.read(step, target.entity, &answered)?;
        Ok(())
    }

    /// Raises the amount the latest read answered by one.
    async fn amend(
        &self,
        tx: &TransactionContext,
        step: usize,
        held: &mut Held,
    ) -> Result<(), Failure> {
        let target = Target::of(self.set_up.case)?;
        let entity = target.entity(self.set_up.model)?;
        let key = key(entity)?;
        let raised = mapping([
            (key.name(), Target::key()),
            (target.amount, amount(held.amount + RAISE)),
        ]);
        let write = Write::of(Mutation::Amend, (entity, key), &raised);
        submit(tx, &write, pointer(step), &mut held.evidence).await
    }

    async fn allocate(&self, tx: &TransactionContext, held: &mut Held) -> Result<(), Failure> {
        let entity = sequenced(self.set_up.model)?;
        let writer = self.calls.writers().of(&entity.identity().to_string())?;
        let key = writer.allocation()?(tx, entity).await?;
        self.seen.borrow_mut().keys.push(key.clone());
        held.key = Some(key);
        Ok(())
    }

    /// Inserts `row` under the key allocated last.
    async fn insert(
        &self,
        tx: &TransactionContext,
        step: usize,
        row: &Mapping,
        held: &mut Held,
    ) -> Result<(), Failure> {
        let entity = sequenced(self.set_up.model)?;
        let key = key(entity)?;
        let allocated = held.key.clone();
        let allocated = allocated.ok_or_else(|| "an insert follows no allocate".to_owned())?;
        let name = key.name();
        if row.get(name).is_some() {
            return Err(Failure::Case(format!("an insert states its own {name}")));
        }
        let members = row.iter().map(|(name, value)| (name, value.clone()));
        let row = mapping(members.chain([(name, allocated)]));
        let write = Write::of(Mutation::Insert, (entity, key), &row);
        submit(tx, &write, pointer(step), &mut held.evidence).await
    }
}

fn pointer(step: usize) -> String {
    format!("/boundary/{step}")
}

/// The entity of `model` whose key a key sequence allocates.
pub(crate) fn sequenced(model: &DomainModel) -> Result<EntityMetadata<'_>, Unassembled> {
    let mut sequenced = model
        .entities()
        .filter(|entity| entity.sequenced_key().is_some());
    match (sequenced.next(), sequenced.next()) {
        (Some(only), None) => Ok(only),
        _ => Err("the model has no one entity whose key a key sequence allocates".to_owned()),
    }
}

/// The context of a transaction that writes.
fn writable(context: Reader<'_>) -> Result<&TransactionContext, Unassembled> {
    match context {
        Reader::Writable(tx) => Ok(tx),
        Reader::Scope(_) | Reader::ReadOnly(_) => {
            Err("a read-only boundary performs no write".to_owned())
        }
    }
}
