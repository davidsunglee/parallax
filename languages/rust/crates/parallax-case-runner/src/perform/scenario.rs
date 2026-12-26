//! A scenario: its steps in authored order, each `uow` group one held
//! transaction on a task of its own, and every other step its own boundary.
//! What each step published or derived is held, as the live objects of the
//! form its calls state, for the later steps that name it: a `mutate` edits
//! them, and an `access` navigates them, and neither reaches the database.
//!
//! A `mutate` declaring a refusal is where a write of its edit is refused, so
//! its amendment is awaited in one attempt with the read of the object it
//! edits, a unit the case does not label.
//!
//! A group runs to commit unless the case states it a plain rollback, which
//! abandons it once its last step has run. A group a flush failure ends
//! reports that failure as the error itself carries it, where the flush
//! ran. A submission declaring the refusal its verb raises is caught at the
//! call and reported under `errors`, and its unit carries on.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

use parallax::{DomainModel, EntityMetadata, ScopedDatabase, Timestamp, TxnContext, Value};
use parallax_core::FieldMetadata;
use parallax_yaml_json::{JsonValue, Mapping};
use tokio::sync::{Mutex, mpsc, oneshot};

use super::read::{Delivery, Reader, Root, tree};
use super::write_sequence::{Evidence, Write, submit_all, submit_each, units};
use super::{Failure, concrete_of, provenance, queried, reaches_many, stated_reads};
use crate::api_calls::objects::{EditedObject, Object, Related, Writers};
use crate::api_calls::{ApiCalls, ReadCall, Row};
use crate::corpus::{self, Unassembled};
use crate::json::{count, index, member, object, sequence, string, text};
use crate::observations::lifecycle::{Call, Purpose};
use crate::observations::{Emission, Observations, Witnessed};
use crate::set_up::options::optimistic_retries;
use crate::set_up::{SetUpCase, fixtures, given};
use crate::wire;

/// What a step asks of its transaction.
enum Command {
    Find {
        call: Rc<dyn ReadCall>,
        stated: JsonValue,
        delivery: Delivery,
    },
    Write(Vec<Write>),
    /// The edit that `assigned` derives, one after another, from the object
    /// the step `read` found, whose amendment the step awaits.
    Amend {
        read: usize,
        assigned: Vec<Row>,
    },
}

/// What a step answered: the roots a find, page or stream delivered, and
/// each refusal its verbs raised as the step declares, by pointer and code.
#[derive(Default)]
struct Answer {
    published: Option<Vec<Rc<dyn Object>>>,
    refused: Vec<(String, &'static str)>,
}

impl Answer {
    fn published(roots: Vec<Rc<dyn Object>>) -> Self {
        Self {
            published: Some(roots),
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

/// The unit of work a step belongs to.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Unit {
    /// The one the case labels.
    Labelled(String),
    /// The attempt holding the read step's object until a write of its edit is
    /// refused, which the case neither labels nor grades the fate of.
    Refusing(usize),
}

/// A group's held transaction, and the fate its task reports once it ends.
struct Group {
    requests: mpsc::UnboundedSender<Request>,
    fate: tokio::task::JoinHandle<Result<JsonValue, String>>,
}

impl Group {
    /// What the group's step `step` answers, `last` where no later step
    /// belongs to the group.
    async fn ask(&self, step: usize, command: Command, last: bool) -> Result<Answer, Failure> {
        let (reply, answer) = oneshot::channel();
        self.requests
            .send(Request {
                step,
                command,
                last,
                reply,
            })
            .map_err(|_| format!("a unit ended before step {step}"))?;
        Ok(answer
            .await
            .map_err(|_| format!("a unit ended during step {step}"))??)
    }
}

/// What a step leaves for the later ones that name it.
enum Held {
    Roots(Vec<Rc<dyn Object>>),
    Edited(Box<dyn EditedObject>),
    Nothing,
}

impl Held {
    /// The objects whose relationships an access of the step navigates: the
    /// ones it read, or the one its edit was made of.
    fn objects(&self) -> Vec<Rc<dyn Object>> {
        match self {
            Self::Roots(roots) => roots.clone(),
            Self::Edited(edited) => vec![edited.source()],
            Self::Nothing => Vec::new(),
        }
    }
}

/// A scenario's walk so far.
struct Walk<'w> {
    set_up: &'w SetUpCase<'w>,
    calls: &'w ApiCalls,
    steps: &'w [JsonValue],
    units: Vec<Option<Unit>>,
    groups: BTreeMap<Unit, Group>,
    held: Vec<Held>,
    /// What each access stating `sameObjectAs` reached once the step it names
    /// had run, by the access.
    reached: BTreeMap<usize, Option<Reached>>,
    /// How many calls arranged a step's object.
    arranging: usize,
    observed: Observed,
}

/// What the steps observed, each entry under its step's pointer.
#[derive(Default)]
struct Observed {
    emissions: Vec<Emission>,
    rows: Vec<JsonValue>,
    calls: Vec<JsonValue>,
    graphs: Vec<JsonValue>,
    errors: Vec<JsonValue>,
    witnessed: Witnessed,
}

impl Observed {
    fn refused(&mut self, at: String, code: &str) {
        self.errors
            .push(object([("at", string(at)), ("errorClass", string(code))]));
    }
}

fn pointer(step: usize) -> String {
    format!("/scenario/{step}")
}

fn entry(step: usize, name: &str, observed: JsonValue) -> JsonValue {
    object([("at", string(pointer(step))), (name, observed)])
}

pub(crate) async fn run(set_up: &SetUpCase<'_>, calls: &ApiCalls) -> Result<Observations, Failure> {
    let steps = sequence(set_up.case.when().get("scenario"));
    if steps.is_empty() {
        return Err(Failure::Case("the case authors no scenario".to_owned()));
    }
    refuse_a_replayable_conflict(set_up)?;
    let mut stated = stated_reads(set_up.case)?;
    let reads = calls.reads(stated.keys().copied())?;
    let mut writes: BTreeMap<_, _> = units(set_up.case)?.into_iter().collect();
    given::apply(set_up).await?;
    let mut walk = Walk {
        set_up,
        calls,
        steps,
        units: steps_units(steps),
        groups: BTreeMap::new(),
        held: Vec::new(),
        reached: BTreeMap::new(),
        arranging: 0,
        observed: Observed::default(),
    };
    for (at, step) in steps.iter().enumerate() {
        set_up.clock.set(walk.instant(at)?);
        let read = reads.get(&at).zip(stated.remove(&at));
        let action = text(member(step, "action"));
        let held = match (action, read, writes.remove(&at)) {
            ("", Some((call, stated)), None) => {
                let call = Rc::clone(call);
                walk.find(at, call, stated).await?
            }
            ("", None, Some(writes)) => walk.write(at, writes).await?,
            ("mutate", None, None) => walk.mutate(at).await?,
            ("access", None, None) => walk.access(at)?,
            ("amend", read, None) => {
                let read = read.as_ref();
                walk.amend(at, read.map(|(call, stated)| (call.as_ref(), stated)))
                    .await?
            }
            _ => return Err(Failure::Case(format!("Rust runs no step like step {at}"))),
        };
        walk.held.push(held);
        walk.remember(at)?;
    }
    walk.finish().await
}

/// The unit each of `steps` belongs to: the one its `uow` labels, and for a
/// `mutate` declaring a refusal the one its read runs in, which holds the two
/// together where the case labels none.
fn steps_units(steps: &[JsonValue]) -> Vec<Option<Unit>> {
    let labelled = steps.iter().map(|step| match text(member(step, "uow")) {
        "" => None,
        label => Some(Unit::Labelled(label.to_owned())),
    });
    let mut units: Vec<_> = labelled.collect();
    for (at, step) in steps.iter().enumerate() {
        if text(member(step, "action")) != "mutate" || member(step, "expectError").is_none() {
            continue;
        }
        if let Some((read, _)) = derivation(steps, at) {
            let unit = units[read].clone().unwrap_or(Unit::Refusing(read));
            units[read] = Some(unit.clone());
            units[at] = Some(unit);
        }
    }
    units
}

/// The read step whose object the edit at step `at` derives from, through any
/// edit its `on` names, and those edits' steps in the order they are made.
fn derivation(steps: &[JsonValue], at: usize) -> Option<(usize, Vec<usize>)> {
    let step = steps.get(at)?;
    match text(member(step, "action")) {
        "" => Some((at, Vec::new())),
        "mutate" => {
            let on = index(member(step, "on")).filter(|on| *on < at)?;
            let (read, mut edits) = derivation(steps, on)?;
            edits.push(at);
            Some((read, edits))
        }
        _ => None,
    }
}

/// What the `mutate` `step` assigns, nothing where it states no `set`.
fn assigned(step: &JsonValue) -> Result<Row, Unassembled> {
    match member(step, "set") {
        None => Ok(Row::default()),
        Some(JsonValue::Mapping(set)) => Ok(Row::new(set.clone())),
        Some(_) => Err("a mutate's set is not a mapping".to_owned()),
    }
}

impl<'w> Walk<'w> {
    /// The Object Query of the read step whose objects the step `at` names,
    /// itself or through its `on`, and the entity it targets.
    fn target(&self, at: usize) -> Result<(&'w JsonValue, EntityMetadata<'w>), Unassembled> {
        let step = &self.steps[at];
        if let Some(query) = member(step, "objectQuery") {
            return Ok((query, self.set_up.entity(queried(query)?)?));
        }
        let on = index(member(step, "on")).filter(|on| *on < at);
        self.target(on.ok_or_else(|| format!("step {at} names no read"))?)
    }

    /// What step `at` answers running `command`, in the group of its unit,
    /// which holds a transaction once its first step runs, or alone.
    async fn answer(&mut self, at: usize, command: Command) -> Result<Answer, Failure> {
        let Some(unit) = &self.units[at] else {
            let rollback = member(&self.steps[at], "rollback") == Some(&JsonValue::Bool(true));
            return alone(self.set_up, self.calls.writers(), at, command, rollback).await;
        };
        let last = self.units[at + 1..]
            .iter()
            .all(|later| later.as_ref() != Some(unit));
        let (set_up, writers) = (self.set_up, self.calls.writers());
        let group = self.groups.entry(unit.clone()).or_insert_with(|| {
            let abandons = match unit {
                Unit::Labelled(label) => abandons(set_up, label),
                Unit::Refusing(_) => false,
            };
            let (scoped, model) = (set_up.scoped.clone(), set_up.model.clone());
            held(scoped, model, Rc::clone(writers), abandons)
        });
        group.ask(at, command, last).await
    }

    /// What step `at` answers running `command`, with the calls it made and
    /// the refusals it met observed.
    async fn asked(&mut self, at: usize, command: Command) -> Result<Answer, Failure> {
        let mark = self.set_up.ledger.mark();
        let mut answer = self.answer(at, command).await?;
        for (at, code) in answer.refused.drain(..) {
            self.observed.refused(at, code);
        }
        self.called(at, &self.set_up.ledger.since(mark));
        Ok(answer)
    }

    /// Observes `calls`, the ones step `at` made.
    fn called(&mut self, at: usize, calls: &[Call]) {
        if !self.set_up.case.state_graded() {
            let emissions = step_emissions(at, &self.steps[at], calls);
            self.observed.emissions.extend(emissions);
            let calls = entry(at, "databaseCalls", count(calls.len()));
            self.observed.calls.push(calls);
        }
    }

    async fn find(
        &mut self,
        at: usize,
        call: Rc<dyn ReadCall>,
        stated: JsonValue,
    ) -> Result<Held, Failure> {
        let JsonValue::Mapping(step) = &self.steps[at] else {
            return Err(Failure::Case(format!("step {at} is not a mapping")));
        };
        expect_rows(self.set_up, step)?;
        let command = Command::Find {
            call,
            stated,
            delivery: Delivery::of(step)?,
        };
        let answer = self.asked(at, command).await?;
        let objects = answer.published.unwrap_or_default();
        let (query, entity) = self.target(at)?;
        let target = entity.identity().to_string();
        let roots = objects.iter().map(|root| Root::of(root.as_ref()).map(Ok));
        let roots = roots.collect::<Result<Vec<_>, Unassembled>>()?;
        let rows = self.set_up.rows(&target, Some(query), &roots, true)?;
        self.observed.rows.push(entry(at, "rows", rows));
        if step.get("expectGraph").is_some() {
            let graph = self.set_up.graph(&target, roots)?;
            self.observed.graphs.push(entry(at, "graph", graph));
        }
        Ok(Held::Roots(objects))
    }

    async fn write(&mut self, at: usize, writes: Vec<Write>) -> Result<Held, Failure> {
        self.asked(at, Command::Write(writes)).await?;
        Ok(Held::Nothing)
    }

    /// A `mutate`: an edit of the object the step its `on` names holds, or of
    /// the edit it holds, which reaches no database. One declaring a refusal
    /// asks its unit to await the edit's amendment besides.
    async fn mutate(&mut self, at: usize) -> Result<Held, Failure> {
        let step = &self.steps[at];
        if member(step, "expectError").is_some() {
            let (read, edits) = derivation(self.steps, at)
                .ok_or_else(|| format!("step {at} edits no object a step read"))?;
            let assigned = edits.into_iter().map(|edit| assigned(&self.steps[edit]));
            let command = Command::Amend {
                read,
                assigned: assigned.collect::<Result<_, _>>()?,
            };
            self.asked(at, command).await?;
            return Ok(Held::Nothing);
        }
        let mark = self.set_up.ledger.mark();
        let assigned = assigned(step)?;
        let Some(edited) = self.edited(at, &assigned)? else {
            self.called(at, &[]);
            return Ok(Held::Nothing);
        };
        let (query, entity) = self.target(at)?;
        let derived = edited.to_wire()?;
        self.calls.writers().hold(entity, &assigned, &derived)?;
        if member(step, "expectRows").is_some() {
            let target = entity.identity().to_string();
            let root = Root::edited(&derived)?;
            let rows = self.set_up.rows(&target, Some(query), &[Ok(root)], true)?;
            self.observed.rows.push(entry(at, "rows", rows));
        }
        self.called(at, &self.set_up.ledger.since(mark));
        Ok(Held::Edited(edited))
    }

    /// The edit assigning `assigned` of what the step the `on` of step `at`
    /// names holds: the one object it read, which the edit leaves as it was,
    /// or the edit it derived. The stand-in answers a read it is told no rows
    /// of with none, so there an edit has nothing to derive from.
    fn edited(
        &self,
        at: usize,
        assigned: &Row,
    ) -> Result<Option<Box<dyn EditedObject>>, Unassembled> {
        let source = index(member(&self.steps[at], "on")).and_then(|on| self.held.get(on));
        let roots = match source {
            Some(Held::Edited(edited)) => return edited.edit(assigned).map(Some),
            Some(Held::Roots(roots)) => &roots[..],
            Some(Held::Nothing) | None => &[],
        };
        match roots {
            [root] => {
                let before = root.to_wire();
                let edited = root.edit(assigned)?;
                if root.to_wire() == before {
                    Ok(Some(edited))
                } else {
                    Err(format!("the edit of step {at} changed the object it edits"))
                }
            }
            [] if self.set_up.offline() => Ok(None),
            roots => Err(format!("step {at} edits {} objects, not one", roots.len())),
        }
    }

    /// An `access`: the contents its `path` reaches from the objects the step
    /// its `on` names holds, keyed by the local name of the entity the path
    /// ends at, and observed where its read loaded them. A path through any
    /// to-many relationship reaches its non-null terminals, and one of to-one
    /// relationships alone one terminal per root, null where its branch
    /// reached none (`m-case-format` *Relationship contents at a step*).
    fn access(&mut self, at: usize) -> Result<Held, Failure> {
        let mark = self.set_up.ledger.mark();
        let on = index(member(&self.steps[at], "on")).and_then(|on| self.held.get(on));
        let objects = on.ok_or_else(|| format!("step {at} accesses no step before it"))?;
        let reached = self.navigate(at, objects.objects())?;
        if let Some(before) = self.reached.remove(&at) {
            let kept = before
                .zip(reached.as_ref())
                .is_some_and(|(before, now)| before.rows().eq(now.rows()));
            self.observed.witnessed.kept.push((at, kept));
        }
        if let Some(reached) = reached {
            let graph = reached.graph()?;
            self.observed.graphs.push(entry(at, "graph", graph));
        }
        self.called(at, &self.set_up.ledger.since(mark));
        Ok(Held::Nothing)
    }

    /// Hands `amend` the object of the provenance step `at` states, which
    /// `read` arranges where a read does.
    async fn amend(
        &mut self,
        at: usize,
        read: Option<(&dyn ReadCall, &JsonValue)>,
    ) -> Result<Held, Failure> {
        let step = &self.steps[at];
        let amended = provenance::amend(self.set_up, self.calls.writers(), step, read).await?;
        self.arranging += amended.arranging;
        if let Some(code) = amended.refused {
            self.observed.refused(pointer(at), code);
        }
        self.called(at, &amended.calls);
        let unchanged = amended.unchanged.map(|unchanged| (at, unchanged));
        self.observed.witnessed.unchanged.extend(unchanged);
        Ok(Held::Nothing)
    }

    /// Holds what each later access naming step `at` by its `sameObjectAs`
    /// reaches now that the step has run.
    fn remember(&mut self, at: usize) -> Result<(), Unassembled> {
        for (access, step) in self.steps.iter().enumerate().skip(at + 1) {
            if index(member(step, "sameObjectAs")) == Some(at) {
                let reached = self.navigate(access, self.held[at].objects())?;
                self.reached.insert(access, reached);
            }
        }
        Ok(())
    }

    /// What the path the access `at` states reaches from `objects`, `None`
    /// where a read did not load a relationship along it.
    fn navigate(
        &self,
        at: usize,
        objects: Vec<Rc<dyn Object>>,
    ) -> Result<Option<Reached>, Unassembled> {
        let (_, mut entity) = self.target(at)?;
        let mut terminals: Vec<_> = objects.into_iter().map(Some).collect();
        let mut fanned = false;
        for navigation in text(member(&self.steps[at], "path")).split('.') {
            let relationship = entity
                .relationship(navigation)
                .ok_or_else(|| format!("{} has no relationship {navigation}", entity.identity()))?;
            let many = reaches_many(relationship);
            fanned |= many;
            let mut next = Vec::new();
            for terminal in terminals {
                match terminal
                    .map(|object| object.related(navigation))
                    .transpose()?
                {
                    None if many => {}
                    None => next.push(None),
                    Some(None) => return Ok(None),
                    Some(Some(Related::One(reached))) => next.push(reached),
                    Some(Some(Related::Many(reached))) => {
                        next.extend(reached.into_iter().map(Some));
                    }
                }
            }
            terminals = next;
            entity = relationship.target();
        }
        if fanned {
            terminals.retain(Option::is_some);
        }
        Ok(Some(Reached {
            entity: entity.identity().name().to_owned(),
            terminals,
        }))
    }

    /// The Transaction Instant step `at`'s unit runs at: for a group, its
    /// first write entry's `at`, and for any other step its own first
    /// entry's.
    fn instant(&self, at: usize) -> Result<Option<Timestamp>, Unassembled> {
        let first = match &self.units[at] {
            Some(unit) => {
                let steps = self.steps.iter().zip(&self.units);
                let mut writes = steps
                    .filter(|(_, step)| step.as_ref() == Some(unit))
                    .map(|(step, _)| sequence(member(step, "write")));
                writes.find_map(<[JsonValue]>::first)
            }
            None => sequence(member(&self.steps[at], "write")).first(),
        };
        match first.and_then(|entry| member(entry, "at")) {
            None => Ok(None),
            Some(JsonValue::String(at)) => at
                .parse()
                .map(Some)
                .map_err(|_| format!("a write's at {at:?} is no instant")),
            Some(_) => Err("a write's at is not a string".to_owned()),
        }
    }

    /// Ends every group, and answers what the scenario observed.
    async fn finish(self) -> Result<Observations, Failure> {
        let fates = fates(self.groups).await?;
        let calls = self.set_up.ledger.mark() - self.arranging;
        let table_state = self.set_up.table_state().await?;
        let Observed {
            emissions,
            rows,
            calls: step_calls,
            graphs,
            errors,
            witnessed,
        } = self.observed;
        let per_step = [
            ("stepRows", rows),
            ("stepDatabaseCalls", step_calls),
            ("stepGraphs", graphs),
            ("errors", errors),
        ]
        .into_iter()
        .filter(|(_, entries)| !entries.is_empty())
        .map(|(name, entries)| (name, JsonValue::Sequence(entries)));
        let observed = [("databaseCalls", count(calls))]
            .into_iter()
            .chain(per_step)
            .chain((!fates.is_empty()).then(|| ("units", object(fates))))
            .chain(table_state.map(|state| ("tableState", state)));
        Ok(Observations::new(emissions, observed).witnessing(witnessed))
    }
}

/// The objects an access's path ends at.
struct Reached {
    /// The local name of their entity.
    entity: String,
    terminals: Vec<Option<Rc<dyn Object>>>,
}

impl Reached {
    /// Where each terminal's row is held.
    fn rows(&self) -> impl Iterator<Item = Option<*const ()>> {
        let terminals = self.terminals.iter();
        terminals.map(|terminal| terminal.as_ref().map(|object| object.row()))
    }

    fn graph(&self) -> Result<JsonValue, Unassembled> {
        let terminals = self.terminals.iter().map(|terminal| match terminal {
            Some(object) => tree(&object.to_wire()),
            None => Ok(JsonValue::Null),
        });
        let terminals = terminals.collect::<Result<_, _>>()?;
        Ok(object([(
            self.entity.as_str(),
            JsonValue::Sequence(terminals),
        )]))
    }
}

/// Refuses, before any group runs, a case grading a group an optimistic
/// conflict rolls back under a policy that would replay it
/// (`m-case-format` *Grouping steps into one unit of work*).
fn refuse_a_replayable_conflict(set_up: &SetUpCase<'_>) -> Result<(), Failure> {
    let Some(JsonValue::Mapping(units)) = set_up.case.then().get("units") else {
        return Ok(());
    };
    let graded = units.iter().any(|(_, unit)| {
        member(unit, "flushFailure").and_then(|failure| member(failure, "shortfall"))
            == Some(&JsonValue::String("optimisticConflict".to_owned()))
    });
    let bound = optimistic_retries(set_up.options.resolved().retry_policy());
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

/// The fate each labelled group's task reports once its unit ends, by label.
/// Any other group commits.
async fn fates(groups: BTreeMap<Unit, Group>) -> Result<Vec<(String, JsonValue)>, Failure> {
    let mut fates = Vec::new();
    for (unit, group) in groups {
        drop(group.requests);
        let fate = group
            .fate
            .await
            .map_err(|error| format!("the task of {unit:?} failed: {error}"))?
            .map_err(|error| format!("{unit:?}: {error}"))?;
        match unit {
            Unit::Labelled(label) => fates.push((label, fate)),
            Unit::Refusing(_) if text(member(&fate, "outcome")) == "committed" => {}
            Unit::Refusing(read) => {
                return Err(Failure::Case(format!(
                    "the attempt of step {read} ended as {fate:?}"
                )));
            }
        }
    }
    Ok(fates)
}

/// Whether the case states the group `label` a plain rollback: rolled back
/// with no flush failure, so it is abandoned once its last step has run.
fn abandons(set_up: &SetUpCase<'_>, label: &str) -> bool {
    let unit = match set_up.case.then().get("units") {
        Some(JsonValue::Mapping(units)) => units.get(label),
        _ => None,
    };
    unit.is_some_and(|unit| {
        member(unit, "outcome") == Some(&JsonValue::String("rolledBack".to_owned()))
            && member(unit, "flushFailure").is_none()
    })
}

/// Before a compile's read step that states one statement, has the
/// stand-in answer it with the rows the step states, since the stand-in
/// evaluates no SQL and a later write may settle against what it
/// publishes.
fn expect_rows(set_up: &SetUpCase<'_>, fields: &Mapping) -> Result<(), Unassembled> {
    let (Some(query), Some(JsonValue::Sequence(rows)), Some(JsonValue::Sequence(statements))) = (
        fields.get("objectQuery"),
        fields.get("expectRows"),
        fields.get("statements"),
    ) else {
        return Ok(());
    };
    if !set_up.offline() || statements.len() != 1 {
        return Ok(());
    }
    let entity = set_up.entity(queried(query)?)?;
    let selected = set_up.selected(entity, Some(query))?;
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
    set_up.answer(rows);
    Ok(())
}

/// The statements step `index` presented, under the pointer each golden is
/// authored at: a find's read and the Flush before it, and a write's DML,
/// less the reads that resolve its sources, acquire its targets or read a
/// flush's coverage, which are counted and never authored.
fn step_emissions<'s>(
    index: usize,
    step: &JsonValue,
    calls: &'s [Call],
) -> impl Iterator<Item = Emission> + 's {
    let finds = member(step, "objectQuery").is_some();
    calls.iter().filter_map(move |call| {
        let member = match (finds, call.purpose) {
            (true, Purpose::Read) => "objectQuery",
            (_, Purpose::Read | Purpose::Owed) => return None,
            (true, Purpose::Write | Purpose::Reservation) => "flush",
            (false, Purpose::Write | Purpose::Reservation) => "write",
        };
        Some(Emission::of(format!("/scenario/{index}/{member}"), call))
    })
}

/// A step outside every group: a read on the scope, or a write in an
/// attempt of its own, which rolls back instead of committing when the step
/// says `rollback`.
async fn alone(
    set_up: &SetUpCase<'_>,
    entities: &Rc<Writers>,
    step: usize,
    command: Command,
    rollback: bool,
) -> Result<Answer, Failure> {
    let writes = match command {
        Command::Find {
            call,
            stated,
            delivery,
        } => {
            let reader = Reader::Scope(&set_up.scoped);
            let delivered = call.deliver(&stated, reader, delivery, entities).await?;
            return Ok(Answer::published(delivered.answered()?));
        }
        Command::Write(writes) => writes,
        Command::Amend { read, .. } => {
            return Err(Failure::Case(format!(
                "step {step} amends what step {read} read in no attempt of its own"
            )));
        }
    };
    let refused = RefCell::new(Vec::new());
    let outcome = set_up
        .scoped
        .transact(async |tx| -> Result<(), Failure> {
            refused.borrow_mut().clear();
            submit_all(set_up, (tx, entities), step, &writes, |at, code| {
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
                set_up.wrote(write)?;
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
/// the objects a step publishes stay on it: it runs each step it is sent
/// against what the attempt's finds and inserts have answered, and ends the
/// transaction after the last, abandoning it when the case states the group a
/// plain rollback. A replay the retry policy runs performs every step the
/// group has run again, at the group's same instant and against objects of its
/// own, and answers none of them twice (`m-case-format` *Unit fates*). The
/// last step answers once the transaction has ended, and a find whose Flush
/// failed once a replay runs it through or the transaction ends, each with
/// what its latest attempt published: the commit's Flush is the last step's
/// own, and no later step runs while the group retries.
fn held(scoped: ScopedDatabase, model: DomainModel, writers: Rc<Writers>, abandons: bool) -> Group {
    let (requests, receiver) = mpsc::unbounded_channel::<Request>();
    let fate = tokio::task::spawn_local(async move {
        let receiver = Mutex::new(receiver);
        let waiting: RefCell<Option<Waiting>> = RefCell::new(None);
        let performed: RefCell<Vec<(usize, Rc<Command>)>> = RefCell::new(Vec::new());
        let finished = Cell::new(false);
        let ended = scoped
            .transact(async |tx| -> Result<(), Unfinished> {
                let mut evidence = Evidence::new(model.clone(), &writers);
                let replayed = performed.borrow().clone();
                for (step, command) in replayed {
                    match perform(tx, step, &command, &mut evidence, &writers).await {
                        Ok(answer) => Waiting::replace(&waiting, step, answer),
                        Err(Halt::Flush(error)) => {
                            Waiting::replace(&waiting, step, Waiting::unpublished());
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
                Waiting::answer(&waiting);
                loop {
                    let Some(request) = receiver.lock().await.recv().await else {
                        return Ok(());
                    };
                    let Request {
                        step,
                        command,
                        last,
                        reply,
                    } = request;
                    let command = Rc::new(command);
                    performed.borrow_mut().push((step, Rc::clone(&command)));
                    finished.set(last);
                    let performed = perform(tx, step, &command, &mut evidence, &writers).await;
                    let (answer, halted) = match performed {
                        Ok(answer) => (answer, None),
                        Err(Halt::Flush(error)) => (
                            Waiting::unpublished(),
                            Some(Unfinished::Failed {
                                at: Some(step),
                                error,
                            }),
                        ),
                        Err(Halt::Broken(message)) => {
                            let _ = reply.send(Err(message));
                            return Err(Unfinished::Broken);
                        }
                    };
                    if !last && halted.is_none() {
                        let _ = reply.send(Ok(answer));
                        continue;
                    }
                    waiting.replace(Some(Waiting {
                        step,
                        reply,
                        answer,
                    }));
                    return match halted {
                        Some(halted) => Err(halted),
                        None if abandons => Err(Unfinished::Abandoned),
                        None => Ok(()),
                    };
                }
            })
            .await;
        Waiting::answer(&waiting);
        let outcome = |outcome: &str| ("outcome", string(outcome));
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
        Answer::published(Vec::new())
    }

    /// Takes `answer` as what step `step` answers, where it is the waiting
    /// step.
    fn replace(waiting: &RefCell<Option<Self>>, step: usize, answer: Answer) {
        if let Some(waiting) = waiting
            .borrow_mut()
            .as_mut()
            .filter(|waiting| waiting.step == step)
        {
            waiting.answer = answer;
        }
    }

    /// Answers the waiting step, where one waits.
    fn answer(waiting: &RefCell<Option<Self>>) {
        if let Some(waiting) = waiting.take() {
            let _ = waiting.reply.send(Ok(waiting.answer));
        }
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

impl From<Failure> for Halt {
    fn from(failure: Failure) -> Self {
        Self::Broken(failure.to_string())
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
/// steps may write against or edit, writes against what the attempt holds, or
/// the amendment of an edit of an object it read.
async fn perform(
    tx: &TxnContext,
    step: usize,
    command: &Command,
    evidence: &mut Evidence,
    entities: &Rc<Writers>,
) -> Result<Answer, Halt> {
    match command {
        Command::Find {
            call,
            stated,
            delivery,
        } => {
            let reader = Reader::Writable(tx);
            let delivered = call.deliver(stated, reader, *delivery, entities).await;
            let roots = match delivered.and_then(|roots| Ok(roots.answered()?)) {
                Err(Failure::Parallax(error)) if flush_failed(&error) => {
                    return Err(Halt::Flush(error));
                }
                roots => roots?,
            };
            evidence.read(step, queried(stated)?, &roots)?;
            Ok(Answer::published(roots))
        }
        Command::Write(writes) => {
            let mut refused = Vec::new();
            submit_each(tx, step, writes, evidence, &mut |at, code| {
                refused.push((at, code));
            })
            .await?;
            Ok(Answer {
                published: None,
                refused,
            })
        }
        Command::Amend { read, assigned } => {
            let refusal = refused_amendment(tx, evidence, *read, assigned).await?;
            Ok(Answer {
                published: None,
                refused: refusal
                    .map(|code| (pointer(step), code))
                    .into_iter()
                    .collect(),
            })
        }
    }
}

/// The code of the refusal the amendment of the object the step `read` found,
/// edited by each of `assigned` in turn, meets: its edit's own where that
/// derives no value, else the one `amend` answers.
async fn refused_amendment(
    tx: &TxnContext,
    evidence: &Evidence,
    read: usize,
    assigned: &[Row],
) -> Result<Option<&'static str>, Failure> {
    let (entity, object) = evidence.root(read)?;
    let (first, further) = assigned
        .split_first()
        .ok_or_else(|| "an amendment edits nothing".to_owned())?;
    let mut last = first;
    let mut edited = object.edit(first)?;
    for assigned in further {
        last = assigned;
        edited = edited.edit(assigned)?;
    }
    match edited.to_wire() {
        Ok(derived) => evidence.hold(entity, last, &derived)?,
        Err(refusal) => return Ok(Some(refusal.code())),
    }
    match edited.amend(tx, None)?.await {
        Ok(()) => Ok(None),
        Err(Failure::Parallax(refusal)) => Ok(Some(refusal.code())),
        Err(failure) => Err(failure),
    }
}
