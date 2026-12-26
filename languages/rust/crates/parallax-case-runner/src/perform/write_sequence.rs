//! The one reader of an authored write: a write-sequence entry, a rejected
//! write, a scenario submission or a conflict attempt is parsed into
//! [`Write`]s here and handed to the verb its form names by [`submit`],
//! against what the unit of work's resolving reads, finds and inserts left
//! in [`Evidence`].
//!
//! A write sequence runs each entry as its own attempt on a root of its
//! own, so no entry takes a key an earlier one reserved. An attempt first
//! finds every existing object it writes against in one read per entity,
//! then buffers its writes through the calls of its form and commits.

use std::rc::Rc;

use parallax::{
    AsOf, AttributeMetadata, DomainModel, EntityMetadata, InheritanceMetadata, Latest,
    TemporalCoordinate, TemporalDimension, Timestamp, TxnContext, Value, Version, Wire, WireObject,
    WireQuery,
};
use parallax_core::{Assignments, AuthoredPayload, StatedKey, WriteIntent, judge_keyed};
use parallax_yaml_json::{JsonValue, Mapping};

use crate::api_calls::objects::{EditedObject, Keyed, Object, Related, Writers};
use crate::api_calls::{ApiCalls, Form, Row};
use crate::case::Case;
use crate::corpus::{self, Unassembled};
use crate::json::{count, member, sequence as list};
use crate::observations::lifecycle::{Call, Purpose};
use crate::observations::{Emission, Observations};
use crate::perform::read::tree;
use crate::perform::{Failure, concrete_of};
use crate::set_up::{SetUpCase, given};
use crate::wire;

/// The verb a write names. A bounded form (`amendUntil` and its siblings)
/// is its verb with the `until` it states.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mutation {
    Insert,
    Amend,
    Replace,
    Delete,
    Terminate,
}

/// The caller's revision a target write states: a version, or the
/// Transaction-Time start of the milestone it writes against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Condition {
    Version(Version),
    TxStart(Timestamp),
}

/// The field a write row may name beside its entity's fields: the version
/// the write's resolving read is declared to observe, which is flush-time
/// context and no field (`m-case-format`).
const OBSERVED_VERSION: &str = "observedVersion";

/// One authored write of one object, owned so a group's task can carry it.
#[derive(Debug, Clone)]
pub(crate) struct Write {
    pub(crate) mutation: Mutation,
    pub(crate) entity: String,
    /// The entity's single key attribute, which addresses the object.
    pub(crate) key: String,
    /// The value the row states for the key, by which a lookup finds the
    /// object: the literal decoded by the key's type, else read by its own
    /// carrier, so a target write states it to the verb as written.
    key_value: Option<Value>,
    /// Each field the write states, by its literal as the case authors it.
    pub(crate) row: Row,
    /// The caller's revision a target write states.
    pub(crate) condition: Option<Condition>,
    /// The version literal a source-backed write's resolving read is
    /// declared to observe.
    pub(crate) observed: Option<JsonValue>,
    pub(crate) on: Option<On>,
    /// The refusal the write's verb is declared to raise at the call.
    pub(crate) refusal: Option<String>,
    /// The Valid-Time window the write states: an insertion's or a target
    /// write's, or, for a source-backed write, the instant its source is
    /// read at, which it never restates.
    pub(crate) valid_from: Option<Timestamp>,
    pub(crate) until: Option<Timestamp>,
    /// The Clock context the write's attempt runs at.
    pub(crate) at: Option<Timestamp>,
}

/// The evidence a submission's `on` names (`m-case-format` *Settling against
/// a grouped find*).
#[derive(Debug, Clone)]
pub(crate) enum On {
    /// The index of a find step of the submission's group.
    Find(usize),
    /// The pointer of an insert submission of the submission's group.
    Insert(String),
}

/// The rows a write submission states: its one `row`, or each of its `rows`.
fn rows(fields: &Mapping) -> Result<Vec<&Mapping>, Unassembled> {
    match (fields.get("row"), fields.get("rows")) {
        (Some(JsonValue::Mapping(row)), None) => Ok(vec![row]),
        (None, None | Some(JsonValue::Null)) => Ok(Vec::new()),
        (None, Some(JsonValue::Sequence(rows))) => rows
            .iter()
            .map(|row| match row {
                JsonValue::Mapping(row) => Ok(row),
                _ => Err("a write row is not a mapping".to_owned()),
            })
            .collect(),
        _ => Err("a write states neither one row nor a list of rows".to_owned()),
    }
}

/// The caller's revision a target write states, if any.
fn condition(fields: &Mapping) -> Result<Option<Condition>, Unassembled> {
    match (fields.get("ifVersion"), instant(fields, "ifTxStart")?) {
        (None, None) => Ok(None),
        (Some(JsonValue::Integer(version)), None) => version
            .to_string()
            .parse::<Version>()
            .map(|version| Some(Condition::Version(version)))
            .map_err(|_| "a write's ifVersion is no version".to_owned()),
        (Some(_), None) => Err("a write's ifVersion is not an integer".to_owned()),
        (None, Some(start)) => Ok(Some(Condition::TxStart(start))),
        (Some(_), Some(_)) => Err("a write states both ifVersion and ifTxStart".to_owned()),
    }
}

/// The evidence a submission's `on` names, if any.
fn on(fields: &Mapping) -> Result<Option<On>, Unassembled> {
    match fields.get("on") {
        None => Ok(None),
        Some(JsonValue::Integer(step)) => step
            .as_i64()
            .and_then(|step| usize::try_from(step).ok())
            .map(|step| Some(On::Find(step)))
            .ok_or_else(|| "a write's `on` is no step index".to_owned()),
        Some(JsonValue::String(pointer)) => Ok(Some(On::Insert(pointer.clone()))),
        Some(_) => Err("a write's `on` is neither an index nor a pointer".to_owned()),
    }
}

impl Write {
    /// The writes the authored submission `fields` makes: one for its `row`,
    /// or one for each of its `rows`. A row naming no `mutation` is a bare
    /// row, an opening of the model's default write root.
    pub(crate) fn parse(model: &DomainModel, fields: &Mapping) -> Result<Vec<Self>, Unassembled> {
        let (mutation, bounded) = match fields.get("mutation") {
            Some(JsonValue::String(mutation)) => self::mutation(mutation)?,
            Some(_) => return Err("a write's mutation is not a string".to_owned()),
            None if fields.get("entity").is_none() => {
                return Self::bare(model, fields).map(|write| vec![write]);
            }
            None => return Err("a write names no mutation".to_owned()),
        };
        let name = match fields.get("entity") {
            Some(JsonValue::String(entity)) => entity.clone(),
            _ => return Err("a write names no entity".to_owned()),
        };
        let entity = corpus::entity(model, &name)?;
        let rows = rows(fields)?;
        let condition = condition(fields)?;
        let on = on(fields)?;
        let refusal = match fields.get("expectError") {
            None => None,
            Some(JsonValue::String(code)) => Some(code.clone()),
            Some(_) => return Err("a write's expectError is not a code".to_owned()),
        };
        let key = key(entity)?;
        let (valid_from, until, at) = (
            instant(fields, "validFrom")?,
            instant(fields, "until")?,
            instant(fields, "at")?,
        );
        if bounded && until.is_none() {
            return Err("a bounded write states no until".to_owned());
        }
        rows.into_iter()
            .map(|row| {
                let (key_value, row, observed) = submitted(entity, key, row);
                Ok(Self {
                    mutation,
                    entity: entity.identity().to_string(),
                    key: key.name().to_owned(),
                    key_value,
                    row,
                    condition,
                    observed,
                    on: on.clone(),
                    refusal: refusal.clone(),
                    valid_from,
                    until,
                    at,
                })
            })
            .collect()
    }

    /// A bare row: an insertion of the model's default write root
    /// (`m-case-format` *Rejected write inputs*).
    fn bare(model: &DomainModel, row: &Mapping) -> Result<Self, Unassembled> {
        let entity = default_root(model)?;
        let key = key(entity)?;
        let (key_value, row, observed) = submitted(entity, key, row);
        Ok(Self {
            mutation: Mutation::Insert,
            entity: entity.identity().to_string(),
            key: key.name().to_owned(),
            key_value,
            row,
            condition: None,
            observed,
            on: None,
            refusal: None,
            valid_from: None,
            until: None,
            at: None,
        })
    }

    pub(crate) fn key_value(&self) -> Option<&Value> {
        self.key_value.as_ref()
    }

    /// Whether the write settles against an existing object it must first
    /// read: a source-backed amendment, replacement or deletion.
    fn owes_a_read(&self) -> bool {
        self.mutation != Mutation::Insert && self.condition.is_none()
    }

    /// The row's every field but its key, which an edit assigns.
    pub(crate) fn assigned(&self) -> Row {
        self.row.without(&self.key)
    }
}

/// The entity a write naming none writes: the root of the model's one
/// inheritance family, or its first entity where it declares none.
pub(crate) fn default_root(model: &DomainModel) -> Result<EntityMetadata<'_>, Unassembled> {
    let roots: Vec<_> = model
        .entities()
        .filter(|entity| matches!(entity.inheritance(), Some(InheritanceMetadata::Root(_))))
        .collect();
    match roots[..] {
        [root] => Some(root),
        [] => model.entities().next(),
        _ => None,
    }
    .ok_or_else(|| "the model names no default write root".to_owned())
}

/// The instant `fields` states as `name`, where it states one.
fn instant(fields: &Mapping, name: &str) -> Result<Option<Timestamp>, Unassembled> {
    match fields.get(name) {
        None => Ok(None),
        Some(JsonValue::String(spelled)) => spelled
            .parse()
            .map(Some)
            .map_err(|_| format!("a write's {name} is no instant")),
        Some(_) => Err(format!("a write's {name} is not a string")),
    }
}

/// The verb `mutation` names, and whether it is the verb's bounded form.
pub(crate) fn mutation(mutation: &str) -> Result<(Mutation, bool), Unassembled> {
    let (verb, bounded) = mutation
        .strip_suffix("Until")
        .map_or((mutation, false), |verb| (verb, true));
    let verb = match verb {
        "insert" => Mutation::Insert,
        "amend" => Mutation::Amend,
        "replace" => Mutation::Replace,
        "delete" if !bounded => Mutation::Delete,
        "terminate" => Mutation::Terminate,
        _ => return Err(format!("Rust runs no {mutation} write")),
    };
    Ok((verb, bounded))
}

/// What `row`, a submitted row of `entity`, states: the value of `key`, by
/// which the lane finds the object; its fields; and the version it declares
/// observed under a name `entity` does not declare (`m-case-format`).
fn submitted(
    entity: EntityMetadata<'_>,
    key: AttributeMetadata<'_>,
    row: &Mapping,
) -> (Option<Value>, Row, Option<JsonValue>) {
    let context = entity
        .fields()
        .all(|field| field.name() != OBSERVED_VERSION);
    let observed = row.get(OBSERVED_VERSION).filter(|_| context).cloned();
    let stated = Row::new(row.clone());
    let row = if observed.is_some() {
        stated.without(OBSERVED_VERSION)
    } else {
        stated
    };
    let key_value = row
        .stated()
        .get(key.name())
        .and_then(|literal| wire::value(key.neutral_type(), literal).or_else(|| carried(literal)));
    (key_value, row, observed)
}

/// The value a key literal its type cannot decode spells by its own
/// carrier, which a target write states to the verb for it to refuse.
fn carried(literal: &JsonValue) -> Option<Value> {
    match literal {
        JsonValue::Bool(boolean) => Some(Value::Boolean(*boolean)),
        JsonValue::Integer(integer) => integer.as_i64().map(Value::Int64),
        JsonValue::Float(float) => Some(Value::Float64(float.to_f64())),
        JsonValue::String(text) => Some(Value::String(text.clone())),
        JsonValue::Null | JsonValue::Sequence(_) | JsonValue::Mapping(_) => None,
    }
}

/// The writes of each unit a case authors: an entry of a write sequence, or
/// a scenario's write step at its index.
pub(crate) fn units(case: &Case) -> Result<Vec<(usize, Vec<Write>)>, Unassembled> {
    let model = case.model()?;
    let parse = |entries: &[JsonValue]| -> Result<Vec<Write>, Unassembled> {
        let writes = entries.iter().map(|entry| match entry {
            JsonValue::Mapping(entry) => Write::parse(model, entry),
            _ => Err("a write entry is not a mapping".to_owned()),
        });
        Ok(writes.collect::<Result<Vec<_>, _>>()?.concat())
    };
    let entries = list(case.when().get("writeSequence"))
        .iter()
        .map(std::slice::from_ref);
    let steps = list(case.when().get("scenario"))
        .iter()
        .map(|step| list(member(step, "write")));
    entries
        .chain(steps)
        .enumerate()
        .filter(|(_, entries)| !entries.is_empty())
        .map(|(index, entries)| Ok((index, parse(entries)?)))
        .collect()
}

pub(crate) async fn run(set_up: &SetUpCase<'_>, calls: &ApiCalls) -> Result<Observations, Failure> {
    calls.reads([])?;
    let entries = units(set_up.case)?;
    if entries.is_empty() {
        return Err(Failure::Case(
            "the case authors no writeSequence".to_owned(),
        ));
    }
    given::apply(set_up).await?;
    let mut emissions = Vec::new();
    for (index, writes) in &entries {
        let mark = set_up.ledger.mark();
        set_up.clock.set(writes.iter().find_map(|write| write.at));
        set_up
            .own_scope()
            .await?
            .transact(async |tx| {
                submit_all(set_up, (tx, calls.writers()), 0, writes, |_, _| ()).await
            })
            .await?;
        for write in writes {
            set_up.wrote(write)?;
        }
        emissions.extend(written(
            &set_up.ledger.since(mark),
            &format!("/writeSequence/{index}"),
        ));
    }
    let calls = set_up.ledger.mark();
    let observed = set_up
        .table_state()
        .await?
        .map(|state| ("tableState", state))
        .into_iter()
        .chain([("databaseCalls", count(calls))]);
    Ok(Observations::new(emissions, observed))
}

/// The emissions of `calls` under `pointer`: what a flush wrote and each key
/// reservation, less the reads a write owes, which no golden authors.
pub(crate) fn written<'c>(
    calls: &'c [Call],
    pointer: &'c str,
) -> impl Iterator<Item = Emission> + 'c {
    calls
        .iter()
        .filter(|call| matches!(call.purpose, Purpose::Write | Purpose::Reservation))
        .map(move |call| Emission::of(pointer, call))
}

/// A rejected case's single write: a keyed write of an existing object
/// judged against the model alone, since the instruction under test owes no
/// read, and any other submitted as a write-sequence entry of one row is.
/// The refusal it meets is the lane's error.
pub(crate) async fn rejected(set_up: &SetUpCase<'_>, write: &JsonValue) -> Result<(), Failure> {
    let JsonValue::Mapping(fields) = write else {
        return Err(Failure::Case(
            "the rejected write is not a mapping".to_owned(),
        ));
    };
    let writes = Write::parse(set_up.model, fields)?;
    if writes.iter().any(Write::owes_a_read) {
        return writes.iter().try_for_each(|write| write.judged(set_up));
    }
    let calls = ApiCalls::wire();
    set_up
        .scoped
        .transact(async |tx| submit_all(set_up, (tx, calls.writers()), 0, &writes, |_, _| ()).await)
        .await
}

impl Write {
    /// Judges this keyed write of an existing object against the model
    /// alone, as preparation judges it before admitting a read of it.
    fn judged(&self, set_up: &SetUpCase<'_>) -> Result<(), Failure> {
        let entity = set_up.entity(&self.entity)?;
        let key = StatedKey::Wire(self.key_value().cloned().unwrap_or(Value::Null));
        let payload = AuthoredPayload::Wire(self.assigned().inputs()?);
        let intent = match self.mutation {
            Mutation::Amend => {
                WriteIntent::Amend(Box::new(move |entity| Assignments::judged(entity, payload)))
            }
            Mutation::Replace => WriteIntent::Replace(Box::new(move |_| Ok(payload))),
            Mutation::Delete => WriteIntent::Delete,
            Mutation::Terminate => WriteIntent::Terminate,
            Mutation::Insert => {
                return Err(Failure::Case(
                    "an insertion writes no existing object".to_owned(),
                ));
            }
        };
        judge_keyed(entity, key, intent)?;
        Ok(())
    }
}

/// Submits `writes`, the writes of step `step`, in `tx` after the resolving
/// reads they owe. A write whose verb raises the refusal it is declared to
/// raise is caught there, and the pointer of its submission and its code
/// handed to `refused`.
pub(crate) async fn submit_all(
    set_up: &SetUpCase<'_>,
    (tx, entities): (&TxnContext, &Rc<Writers>),
    step: usize,
    writes: &[Write],
    mut refused: impl FnMut(String, &'static str),
) -> Result<(), Failure> {
    let mut evidence = resolving_reads(set_up, (tx, entities), step, writes).await?;
    submit_each(tx, step, writes, &mut evidence, &mut refused).await
}

/// Submits `writes`, the writes of step `step`, in `tx` against what
/// `evidence` holds, catching each declared refusal as
/// [`submit_all`] does.
pub(crate) async fn submit_each(
    tx: &TxnContext,
    step: usize,
    writes: &[Write],
    evidence: &mut Evidence,
    refused: &mut impl FnMut(String, &'static str),
) -> Result<(), Failure> {
    for (submission, write) in writes.iter().enumerate() {
        let pointer = format!("/scenario/{step}/write/{submission}");
        match submit(tx, write, pointer.clone(), evidence).await {
            Err(Failure::Parallax(error)) if write.refuses(&error) => {
                refused(pointer, error.code());
            }
            outcome => outcome?,
        }
    }
    Ok(())
}

impl Write {
    /// Whether `error` is the refusal the write is declared to raise.
    pub(crate) fn refuses(&self, error: &parallax::Error) -> bool {
        self.refusal.as_deref() == Some(error.code())
    }
}

/// The resolving reads `writes`, a unit's submissions, owe (`m-case-format`
/// *Resolving reads a write owes*): one read per Entity whose existing
/// objects they write against, every one before the first write, under step
/// `step`. A row an earlier submission inserts owes none, and neither does a
/// target write, which states its revision. A read of an Entity with Valid
/// Time is pinned at the instant its writes' `validFrom` states, so there is
/// one read per Entity and instant.
pub(crate) async fn resolving_reads(
    set_up: &SetUpCase<'_>,
    (tx, entities): (&TxnContext, &Rc<Writers>),
    step: usize,
    writes: &[Write],
) -> Result<Evidence, Failure> {
    let mut evidence = Evidence::new(set_up.model.clone(), entities);
    for keyed in owed(set_up.model, writes)? {
        let entity = set_up.entity(&keyed.entity)?;
        set_up.expect_read(entity, key(entity)?.name(), &keyed.keys);
        let calls = entities.of(&keyed.entity)?;
        let found = calls.current(tx, &keyed, entities).await?;
        evidence.read(step, &keyed.entity, &found)?;
    }
    Ok(evidence)
}

/// The reads of the rows `writes`, a unit's submissions, address by key.
fn owed(model: &DomainModel, writes: &[Write]) -> Result<Vec<Keyed>, Unassembled> {
    let mut owed = Vec::<(&str, Option<Timestamp>, Vec<Value>)>::new();
    for (submission, write) in writes.iter().enumerate() {
        let inserted = writes[..submission].iter().any(|earlier| {
            earlier.mutation == Mutation::Insert
                && earlier.entity == write.entity
                && earlier.key_value() == write.key_value()
        });
        let Some(key) = write
            .key_value()
            .filter(|_| write.owes_a_read() && !inserted)
        else {
            continue;
        };
        let entity = corpus::entity(model, &write.entity)?;
        let valid_at = write.valid_from.filter(|_| valid(entity));
        match owed
            .iter_mut()
            .find(|(entity, at, _)| *entity == write.entity && *at == valid_at)
        {
            Some((_, _, keys)) if keys.contains(key) => {}
            Some((_, _, keys)) => keys.push(key.clone()),
            None => owed.push((&write.entity, valid_at, vec![key.clone()])),
        }
    }
    owed.into_iter()
        .map(|(name, valid_at, keys)| {
            let entity = corpus::entity(model, name)?;
            let query = Wire::query(name).is_in(key(entity)?.name(), keys.iter().cloned());
            Ok(Keyed {
                entity: name.to_owned(),
                query: current(entity, query, valid_at),
                valid_at,
                keys,
            })
        })
        .collect()
}

/// Each read of rows by their keys that the writes a case authors owe. A
/// write naming evidence of its own unit's finds owes none.
pub(crate) fn keyed_reads(case: &Case) -> Result<Vec<Keyed>, Unassembled> {
    let model = case.model()?;
    let grouped = |index: usize| {
        let step = list(case.when().get("scenario")).get(index);
        step.is_some_and(|step| member(step, "uow").is_some())
    };
    let units = units(case)?.into_iter();
    let reads = units
        .filter(|(index, _)| !grouped(*index))
        .map(|(_, writes)| owed(model, &writes));
    Ok(reads
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .flatten()
        .collect())
}

/// Whether `entity` has Valid Time.
fn valid(entity: EntityMetadata<'_>) -> bool {
    entity.as_of_axis(TemporalDimension::ValidTime).is_some()
}

/// `query` over `entity`'s current milestones: Latest on every As-Of Axis it
/// declares, but as of `pinned` on Valid Time where the write states one.
fn current(entity: EntityMetadata<'_>, query: WireQuery, pinned: Option<Timestamp>) -> WireQuery {
    entity
        .as_of_axes()
        .fold(query, |query, axis| match (axis.dimension(), pinned) {
            (TemporalDimension::ValidTime, Some(instant)) => query.valid_time(AsOf(instant)),
            (TemporalDimension::ValidTime, None) => query.valid_time(Latest),
            (TemporalDimension::TransactionTime, _) => query.tx_time(Latest),
        })
}

/// What a unit of work holds to write against, in the order it met them:
/// each object a find's graph reaches, under the find's step and the
/// object's entity, and each object an insert answered under the insert's
/// pointer and entity.
pub(crate) struct Evidence {
    model: DomainModel,
    writers: Rc<Writers>,
    readings: Vec<(usize, Vec<Reached>)>,
    inserted: Vec<(String, Reached)>,
}

/// An object a unit of work met, under its entity's name.
type Reached = (String, Rc<dyn Object>);

impl Evidence {
    pub(crate) fn new(model: DomainModel, writers: &Rc<Writers>) -> Self {
        Self {
            model,
            writers: Rc::clone(writers),
            readings: Vec::new(),
            inserted: Vec::new(),
        }
    }

    /// Holds every object `roots`, a read of `target` at step `step`,
    /// reaches: each root, then what its included relationships reach.
    pub(crate) fn read(
        &mut self,
        step: usize,
        target: &str,
        roots: &[Rc<dyn Object>],
    ) -> Result<(), Unassembled> {
        let entity = corpus::entity(&self.model, target)?;
        let mut reached = Vec::new();
        for root in roots {
            reach(entity, root, &mut reached);
        }
        self.readings.push((step, reached));
        Ok(())
    }

    /// The first object the find at step `step` published, under the entity it
    /// targets.
    pub(crate) fn root(&self, step: usize) -> Result<(&str, &dyn Object), Unassembled> {
        let mut readings = self.readings.iter().filter(|(read, _)| *read == step);
        readings
            .find_map(|(_, reached)| reached.first())
            .map(|(entity, root)| (entity.as_str(), root.as_ref()))
            .ok_or_else(|| format!("step {step} read no object"))
    }

    /// Whether the calls spell the members of a write in code, which may state
    /// other values than its row does. A Wire call hands the row over as the
    /// document it is.
    fn spelled(&self) -> bool {
        self.writers.form() == Form::Typed
    }

    /// Holds `object`, one of `entity`, to the values `stated` that a call
    /// built it of ([`Writers::hold`]).
    pub(crate) fn hold(
        &self,
        entity: &str,
        stated: &Row,
        object: &WireObject,
    ) -> Result<(), Unassembled> {
        let entity = corpus::entity(&self.model, entity)?;
        self.writers.hold(entity, stated, object)
    }

    /// The object `write` settles against: the one its `on` names, else its
    /// unit's own insert of it, else its unit's latest writable reading of
    /// it. A read object stands at the Valid-Time instant the write states,
    /// where it states one, and at the version it declares observed, where
    /// it declares one.
    fn source(&self, write: &Write) -> Result<Rc<dyn Object>, Unassembled> {
        let source = match &write.on {
            Some(On::Find(step)) => self.reading(write, Some(*step))?,
            Some(On::Insert(pointer)) => self.insertion(write, Some(pointer)),
            None => match self.insertion(write, None) {
                Some(inserted) => Some(inserted),
                None => self.reading(write, None)?,
            },
        };
        source.map(Rc::clone).ok_or_else(|| {
            let (entity, key) = (&write.entity, write.key_value());
            format!("no evidence holds the {entity} row {key:?}")
        })
    }

    /// The edit `write` makes of the object it settles against. One the model
    /// refuses derives no value, and its write answers the refusal. A Wire
    /// edit is written unread, as an application writes one.
    fn edited(&self, write: &Write) -> Result<Box<dyn EditedObject>, Unassembled> {
        let assigned = write.assigned();
        let edited = self.source(write)?.edit(&assigned)?;
        if self.spelled()
            && let Ok(derived) = edited.to_wire()
        {
            self.hold(&write.entity, &assigned, &derived)?;
        }
        Ok(edited)
    }

    /// The object `write` addresses among those the unit inserted, or the one
    /// the insert at `pointer` answered.
    fn insertion(&self, write: &Write, pointer: Option<&str>) -> Option<&Rc<dyn Object>> {
        self.inserted
            .iter()
            .rev()
            .filter(|(_, (entity, _))| *entity == write.entity)
            .find(|(at, (_, inserted))| {
                pointer.map_or_else(|| write.names(&inserted.to_wire()), |pointer| at == pointer)
            })
            .map(|(_, (_, inserted))| inserted)
    }

    /// The object `write` addresses among those the find at `step` read, or
    /// the latest writable one any find of the unit read.
    fn reading(
        &self,
        write: &Write,
        step: Option<usize>,
    ) -> Result<Option<&Rc<dyn Object>>, Unassembled> {
        let pinned = |object: &dyn Object| {
            write.valid_from.is_none_or(|start| {
                let valid = object.pin().and_then(|pin| pin.valid_time());
                valid.is_none_or(|valid| valid == TemporalCoordinate::At(start))
            })
        };
        let writable = |object: &dyn Object| {
            object
                .pin()
                .is_none_or(|pin| pin.tx_time() == TemporalCoordinate::Latest)
        };
        let read = self
            .readings
            .iter()
            .rev()
            .filter(|(read, _)| step.is_none_or(|step| *read == step))
            .find_map(|(_, objects)| {
                objects.iter().rev().find(|(entity, object)| {
                    *entity == write.entity
                        && write.names(&object.to_wire())
                        && pinned(object.as_ref())
                        && (step.is_some() || writable(object.as_ref()))
                })
            })
            .map(|(_, object)| object);
        if let (Some(observed), Some(object)) = (&write.observed, read) {
            let entity = corpus::entity(&self.model, &write.entity)?;
            let version = entity
                .attributes()
                .find(AttributeMetadata::optimistic_locking)
                .and_then(|version| object.to_wire().get(version.name()).cloned());
            if version.as_ref().map(wire::literal).as_ref() != Some(observed) {
                return Err(format!(
                    "the {} row {:?} was read at version {version:?}, not the declared {observed:?}",
                    write.entity,
                    write.key_value()
                ));
            }
        }
        Ok(read)
    }
}

impl Write {
    /// Whether `object`, one of the write's entity, is the one it addresses.
    fn names(&self, object: &WireObject) -> bool {
        object.get(&self.key) == self.key_value()
    }
}

/// Pushes `object`, one of `entity`, onto `reached` under its entity's name
/// and, a family member's, its concrete's besides, then each object a
/// relationship its read included at its path reaches. A relationship the
/// calls follow nowhere reaches none.
fn reach(entity: EntityMetadata<'_>, object: &Rc<dyn Object>, reached: &mut Vec<Reached>) {
    reached.push((entity.identity().to_string(), Rc::clone(object)));
    let concrete = match tree(&object.to_wire()) {
        Ok(JsonValue::Mapping(fields)) => concrete_of(entity, &fields).ok(),
        _ => None,
    };
    if let Some(concrete) = concrete.filter(|concrete| concrete.id() != entity.id()) {
        reached.push((concrete.identity().to_string(), Rc::clone(object)));
    }
    for relationship in entity.relationships() {
        let related = match object.related(relationship.name()) {
            Ok(Some(Related::One(related))) => related.into_iter().collect(),
            Ok(Some(Related::Many(related))) => related,
            Ok(None) | Err(_) => continue,
        };
        for related in related {
            reach(relationship.target(), &related, reached);
        }
    }
}

/// Hands `write`, the submission at `pointer`, to the verb its form names:
/// a target write with its caller's revision, and any other against what
/// `evidence` holds, which then holds the object an insert answers.
pub(crate) async fn submit(
    tx: &TxnContext,
    write: &Write,
    pointer: String,
    evidence: &mut Evidence,
) -> Result<(), Failure> {
    let writer = evidence.writers.of(&write.entity)?;
    if write.condition.is_some() {
        return writer.target(tx, write)?.await;
    }
    // A source-backed write starts where its source stands, so it states no
    // start of its own.
    match write.mutation {
        Mutation::Insert => {
            let inserted = writer.insert(tx, write, &evidence.writers)?.await?;
            if evidence.spelled() {
                evidence.hold(&write.entity, &write.row, &inserted.to_wire())?;
            }
            let inserted = (write.entity.clone(), inserted);
            evidence.inserted.push((pointer, inserted));
            Ok(())
        }
        Mutation::Amend => evidence.edited(write)?.amend(tx, write.until)?.await,
        Mutation::Replace => evidence.edited(write)?.replace(tx, write.until)?.await,
        Mutation::Delete => evidence.source(write)?.delete(tx)?.await,
        Mutation::Terminate => {
            let source = evidence.source(write)?;
            source.terminate(tx, write.until)?.await
        }
    }
}

/// The single key attribute of `entity`; a composite key is refused.
pub(crate) fn key(entity: EntityMetadata<'_>) -> Result<AttributeMetadata<'_>, Unassembled> {
    match entity
        .attributes()
        .filter(AttributeMetadata::is_primary_key)
        .collect::<Vec<_>>()[..]
    {
        [key] => Ok(key),
        _ => Err(format!("{} has no single key attribute", entity.identity())),
    }
}

#[cfg(test)]
mod tests;
