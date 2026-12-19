//! The one reader of an authored write: a write-sequence entry, a rejected
//! write, a scenario submission or a conflict attempt is parsed into
//! [`Write`]s here and handed to the verb its form names by [`submit`],
//! against what the unit of work's resolving reads, finds and inserts left
//! in [`Evidence`].
//!
//! A write sequence runs each entry as its own attempt on a root of its
//! own, so no entry takes a key an earlier one reserved. An attempt first
//! finds every existing object it writes against in one read per entity,
//! then buffers its writes through the Wire API and commits.

use parallax::{
    AsOf, AttributeMetadata, DomainModel, EntityMetadata, FieldPosition, InheritanceMetadata,
    Inserted, Latest, NeutralType, Node, Readable, TemporalCoordinate, TemporalDimension,
    Timestamp, TxnContext, Value, Version, Wire, WireDraft, WireObjectInput, WireQuery,
};
use parallax_core::{
    AuthoredPayload, DeferredPayload, DocumentShape, FieldForm, FieldShape, StatedKey,
    WireFieldInput, WireInputs, WriteIntent, judge_keyed,
};
use parallax_yaml_json::{JsonValue, Mapping, to_value};

use super::recording::Purpose;
use super::{Context, Emission, Failure, Ran, count};
use crate::corpus::{self, Unassembled};
use crate::wire;

/// The verb a write names. A bounded form (`amendUntil` and its siblings)
/// is its verb with the `until` it states.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Mutation {
    Insert,
    Amend,
    Replace,
    Delete,
    Terminate,
}

/// The caller's revision a target write states: a version, or the
/// Transaction-Time start of the milestone it writes against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Condition {
    Version(Version),
    TxStart(Timestamp),
}

/// The field a write row may name beside its entity's fields: the version
/// the write's resolving read is declared to observe, which is flush-time
/// context and no field (`m-case-format`).
const OBSERVED_VERSION: &str = "observedVersion";

/// One authored write of one object, owned so a group's task can carry it.
#[derive(Debug, Clone)]
pub(super) struct Write {
    pub(super) mutation: Mutation,
    pub(super) entity: String,
    /// The entity's single key attribute, which addresses the object.
    pub(super) key: String,
    /// Each named field's Wire input, the key's included.
    pub(super) row: Vec<(String, WireFieldInput)>,
    /// Each named field's literal as the case authors it.
    pub(super) authored: Mapping,
    /// The caller's revision a target write states.
    pub(super) condition: Option<Condition>,
    /// The version a source-backed write's resolving read is declared to
    /// observe.
    pub(super) observed: Option<Value>,
    pub(super) on: Option<On>,
    /// The refusal the write's verb is declared to raise at the call.
    pub(super) refusal: Option<String>,
    /// The Valid-Time window the write states: an insertion's or a target
    /// write's, or, for a source-backed write, the instant its source is
    /// read at, which it never restates.
    pub(super) valid_from: Option<Timestamp>,
    pub(super) until: Option<Timestamp>,
    /// The Clock context the write's attempt runs at.
    pub(super) at: Option<Timestamp>,
}

/// The evidence a submission's `on` names (`m-case-format` *Settling against
/// a grouped find*).
#[derive(Debug, Clone)]
pub(super) enum On {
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
    pub(super) fn parse(model: &DomainModel, fields: &Mapping) -> Result<Vec<Self>, Unassembled> {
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
        let key = key(entity)?.name().to_owned();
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
                let (row, authored, observed) = submitted(entity, row)?;
                Ok(Self {
                    mutation,
                    entity: name.clone(),
                    key: key.clone(),
                    row,
                    authored,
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

    /// A bare row: an insertion of the model's default write root, the root
    /// of its one inheritance family, or its first entity where it declares
    /// none (`m-case-format` *Rejected write inputs*).
    fn bare(model: &DomainModel, row: &Mapping) -> Result<Self, Unassembled> {
        let roots: Vec<_> = model
            .entities()
            .filter(|entity| matches!(entity.inheritance(), Some(InheritanceMetadata::Root(_))))
            .collect();
        let entity = match roots[..] {
            [root] => Some(root),
            [] => model.entities().next(),
            _ => None,
        }
        .ok_or_else(|| "the model names no default write root".to_owned())?;
        let (row, authored, observed) = submitted(entity, row)?;
        Ok(Self {
            mutation: Mutation::Insert,
            entity: entity.identity().to_string(),
            key: key(entity)?.name().to_owned(),
            row,
            authored,
            condition: None,
            observed,
            on: None,
            refusal: None,
            valid_from: None,
            until: None,
            at: None,
        })
    }

    pub(super) fn key_value(&self) -> Option<&Value> {
        self.row
            .iter()
            .find(|(name, _)| *name == self.key)
            .and_then(|(_, input)| match input {
                WireFieldInput::Scalar(value) => Some(value),
                WireFieldInput::List(_) | WireFieldInput::ValueObject(_) => None,
            })
    }

    /// Whether the write settles against an existing object it must first
    /// read: a source-backed amendment, replacement or deletion.
    fn owes_a_read(&self) -> bool {
        self.mutation != Mutation::Insert && self.condition.is_none()
    }

    /// The write's insertion in `tx`, over the Valid-Time window it states.
    fn insert<'t>(&self, tx: &'t TxnContext) -> parallax::Insert<'t, WireObjectInput> {
        let insert = tx.insert(self.payload());
        let insert = match self.valid_from {
            Some(start) => insert.valid_from(start),
            None => insert,
        };
        match self.until {
            Some(end) => insert.until(end),
            None => insert,
        }
    }

    /// The write's row as an insertion or replacement payload.
    fn payload(&self) -> WireObjectInput {
        self.row.iter().fold(
            Wire::object(self.entity.clone()),
            |payload, (name, value)| payload.set(name.clone(), value.clone()),
        )
    }

    /// Assigns the row's every field but its key.
    fn assign(&self, draft: &mut WireDraft) {
        self.row
            .iter()
            .filter(|(name, _)| *name != self.key)
            .for_each(|(name, value)| draft.set(name.clone(), value.clone()));
    }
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
pub(super) fn mutation(mutation: &str) -> Result<(Mutation, bool), Unassembled> {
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

/// A submitted row's fields, their literals as authored, and the version
/// it declares observed.
type Submitted = (Vec<(String, WireFieldInput)>, Mapping, Option<Value>);

/// A submitted row's fields, their literals as authored, and the version
/// it declares observed. Each
/// value is read as its field's shape declares, a value object's fields
/// and a list's elements by theirs; a literal that spells no such value,
/// and a field the entity does not declare, reach the verb as they are
/// written, so the shipped API refuses them as it refuses any Wire object.
fn submitted(entity: EntityMetadata<'_>, row: &Mapping) -> Result<Submitted, Unassembled> {
    let mut observed = None;
    let mut fields = Vec::new();
    let mut authored = Vec::new();
    for (name, literal) in row.iter() {
        let declared = declared(entity, name);
        if name == OBSERVED_VERSION && matches!(declared, Declared::None) {
            observed = Some(
                raw_value(literal).ok_or_else(|| format!("{name} = {literal:?} is no version"))?,
            );
        } else {
            fields.push((name.to_owned(), declared.input(literal)?));
            authored.push((name.to_owned(), literal.clone()));
        }
    }
    let authored = Mapping::from_entries(authored).map_err(|repeated| repeated.to_string())?;
    Ok((fields, authored, observed))
}

/// The Wire input `literal` states for `entity`'s field `name`, as a
/// submitted row's field reads it.
pub(super) fn assignment(
    entity: EntityMetadata<'_>,
    name: &str,
    literal: &JsonValue,
) -> Result<WireFieldInput, Unassembled> {
    declared(entity, name).input(literal)
}

/// What an entity declares a field of a submitted row to hold.
#[derive(Clone, Copy)]
enum Declared<'m> {
    /// The field's shape, where the entity stores rows.
    Shaped(&'m FieldShape),
    /// An attribute of an entity storing no rows of its own.
    Attribute(NeutralType),
    None,
}

/// What `entity` declares its field `name` to hold.
fn declared<'m>(entity: EntityMetadata<'m>, name: &str) -> Declared<'m> {
    let position = entity
        .fields()
        .position(|field| field.name() == name)
        .map(FieldPosition::new);
    match (position, entity.mapping()) {
        (Some(position), Some(mapping)) => Declared::Shaped(mapping.shape(position)),
        (Some(position), None) => entity
            .attribute_at(position)
            .map_or(Declared::None, |attribute| {
                Declared::Attribute(attribute.neutral_type())
            }),
        (None, _) => Declared::None,
    }
}

impl Declared<'_> {
    /// The Wire input `literal` states for the field.
    fn input(self, literal: &JsonValue) -> Result<WireFieldInput, Unassembled> {
        let typed = match (self, literal) {
            (Self::Attribute(declared), literal) => {
                wire::value(declared, literal).map(WireFieldInput::Scalar)
            }
            (Self::Shaped(shape), literal) => shaped(shape.form(), literal)?,
            (Self::None, _) => None,
        };
        typed.map_or_else(|| raw(literal), Ok)
    }
}

/// The Wire input `literal` states for a field of `form`, each leaf read as
/// its declared type; none where the literal contradicts the form.
fn shaped(form: &FieldForm, literal: &JsonValue) -> Result<Option<WireFieldInput>, Unassembled> {
    let leaf = |declared, literal: &JsonValue| {
        wire::value(declared, literal).map_or_else(|| raw(literal), |value| Ok(value.into()))
    };
    let object = |document: &DocumentShape, fields: &Mapping| {
        fields
            .iter()
            .try_fold(WireInputs::default(), |inputs, (name, literal)| {
                document
                    .position(name)
                    .map_or(Declared::None, |index| {
                        Declared::Shaped(&document.fields()[index])
                    })
                    .input(literal)
                    .map(|input| inputs.set(name, input))
            })
            .map(WireFieldInput::ValueObject)
    };
    Ok(Some(match (form, literal) {
        (_, JsonValue::Null) => WireFieldInput::Scalar(Value::Null),
        (FieldForm::Scalar(declared), literal) => {
            return Ok(wire::value(*declared, literal).map(WireFieldInput::Scalar));
        }
        (FieldForm::Scalars(declared), JsonValue::Sequence(items)) => WireFieldInput::List(
            items
                .iter()
                .map(|item| leaf(*declared, item))
                .collect::<Result<_, _>>()?,
        ),
        (FieldForm::Document(document), JsonValue::Mapping(fields)) => object(document, fields)?,
        (FieldForm::Documents(document), JsonValue::Sequence(items)) => WireFieldInput::List(
            items
                .iter()
                .map(|item| match item {
                    JsonValue::Mapping(fields) => object(document, fields),
                    item => raw(item),
                })
                .collect::<Result<_, _>>()?,
        ),
        _ => return Ok(None),
    }))
}

/// The Wire input a literal spells by its own carriers, read as no field
/// declares it.
fn raw(literal: &JsonValue) -> Result<WireFieldInput, Unassembled> {
    Ok(match literal {
        JsonValue::Sequence(items) => {
            WireFieldInput::List(items.iter().map(raw).collect::<Result<_, _>>()?)
        }
        JsonValue::Mapping(fields) => WireFieldInput::ValueObject(
            fields
                .iter()
                .try_fold(WireInputs::default(), |inputs, (name, literal)| {
                    raw(literal).map(|input| inputs.set(name, input))
                })?,
        ),
        scalar => WireFieldInput::Scalar(
            raw_value(scalar).ok_or_else(|| format!("{scalar:?} is no value"))?,
        ),
    })
}

/// The scalar value a literal spells by its own carrier.
fn raw_value(literal: &JsonValue) -> Option<Value> {
    match literal {
        JsonValue::Null => Some(Value::Null),
        JsonValue::Bool(boolean) => Some(Value::Boolean(*boolean)),
        JsonValue::Integer(integer) => integer.as_i64().map(Value::Int64),
        JsonValue::Float(float) => Some(Value::Float64(float.to_f64())),
        JsonValue::String(text) => Some(Value::String(text.clone())),
        JsonValue::Sequence(_) | JsonValue::Mapping(_) => None,
    }
}

pub(super) async fn sequence(context: &Context<'_>) -> Result<Ran, Failure> {
    let entries = match context.case.when().get("writeSequence") {
        Some(JsonValue::Sequence(entries)) => entries
            .iter()
            .map(|entry| match entry {
                JsonValue::Mapping(entry) => Write::parse(&context.model, entry),
                _ => Err("a writeSequence entry is not a mapping".to_owned()),
            })
            .collect::<Result<Vec<_>, _>>()?,
        _ => {
            return Err(Failure::Case(
                "the case authors no writeSequence".to_owned(),
            ));
        }
    };
    super::given::apply(context).await?;
    let mut emissions = Vec::new();
    for (index, writes) in entries.iter().enumerate() {
        let mark = context.ledger.mark();
        context.clock.set(writes.iter().find_map(|write| write.at));
        context
            .own_scope()
            .await?
            .transact(async |tx| submit_all(context, tx, 0, writes, |_, _| ()).await)
            .await?;
        for write in writes {
            context.wrote(write)?;
        }
        emissions.extend(written(
            &context.ledger.since(mark),
            &format!("/writeSequence/{index}"),
        ));
    }
    let calls = context.ledger.mark();
    let observations = context
        .table_state()
        .await?
        .map(|state| ("tableState", state))
        .into_iter()
        .chain([("databaseCalls", count(calls))])
        .collect();
    Ok(Ran {
        emissions,
        observations,
    })
}

/// The emissions of `calls` under `pointer`: what a flush wrote and each key
/// reservation, less the reads a write owes, which no golden authors.
pub(super) fn written<'c>(
    calls: &'c [super::Call],
    pointer: &'c str,
) -> impl Iterator<Item = Emission> + 'c {
    calls
        .iter()
        .filter(|call| call.purpose != Purpose::Read)
        .map(move |call| Emission::of(pointer, call))
}

/// A rejected case's single write: a keyed write of an existing object
/// judged against the model alone, since the instruction under test owes no
/// read, and any other submitted as a write-sequence entry of one row is.
/// The refusal it meets is the lane's error.
pub(super) async fn rejected(context: &Context<'_>, write: &JsonValue) -> Result<(), Failure> {
    let JsonValue::Mapping(fields) = write else {
        return Err(Failure::Case(
            "the rejected write is not a mapping".to_owned(),
        ));
    };
    let writes = Write::parse(&context.model, fields)?;
    if writes.iter().any(Write::owes_a_read) {
        return writes.iter().try_for_each(|write| write.judged(context));
    }
    context
        .scoped
        .transact(async |tx| submit_all(context, tx, 0, &writes, |_, _| ()).await)
        .await
}

impl Write {
    /// Judges this keyed write of an existing object against the model
    /// alone, as preparation judges it before admitting a read of it.
    fn judged(&self, context: &Context<'_>) -> Result<(), Failure> {
        let entity = context.entity(&self.entity)?;
        let key = StatedKey::Wire(self.key_value().cloned().unwrap_or(Value::Null));
        let assigned = self
            .row
            .iter()
            .filter(|(name, _)| *name != self.key)
            .fold(WireInputs::default(), |inputs, (name, input)| {
                inputs.set(name.clone(), input.clone())
            });
        let payload: DeferredPayload<'_> = Box::new(move |_| Ok(AuthoredPayload::Wire(assigned)));
        let intent = match self.mutation {
            Mutation::Amend => WriteIntent::Amend(payload),
            Mutation::Replace => WriteIntent::Replace(payload),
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
pub(super) async fn submit_all(
    context: &Context<'_>,
    tx: &TxnContext,
    step: usize,
    writes: &[Write],
    mut refused: impl FnMut(String, &'static str),
) -> Result<(), Failure> {
    let mut evidence = resolving_reads(context, tx, step, writes).await?;
    submit_each(tx, step, writes, &mut evidence, &mut refused).await
}

/// Submits `writes`, the writes of step `step`, in `tx` against what
/// `evidence` holds, catching each declared refusal as
/// [`submit_all`] does.
pub(super) async fn submit_each(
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
    pub(super) fn refuses(&self, error: &parallax::Error) -> bool {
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
pub(super) async fn resolving_reads(
    context: &Context<'_>,
    tx: &TxnContext,
    step: usize,
    writes: &[Write],
) -> Result<Evidence, Failure> {
    let owed = writes
        .iter()
        .enumerate()
        .filter(|(submission, write)| {
            write.owes_a_read()
                && !writes[..*submission].iter().any(|earlier| {
                    earlier.mutation == Mutation::Insert
                        && earlier.entity == write.entity
                        && earlier.key_value() == write.key_value()
                })
        })
        .filter_map(|(_, write)| {
            let pinned = write
                .valid_from
                .filter(|_| context.entity(&write.entity).is_ok_and(valid));
            write.key_value().map(|key| (write, pinned, key.clone()))
        })
        .fold(
            Vec::<(&Write, Option<Timestamp>, Vec<Value>)>::new(),
            |mut owed, (write, pinned, key)| {
                match owed
                    .iter_mut()
                    .find(|(first, at, _)| first.entity == write.entity && *at == pinned)
                {
                    Some((_, _, keys)) if keys.contains(&key) => {}
                    Some((_, _, keys)) => keys.push(key),
                    None => owed.push((write, pinned, vec![key])),
                }
                owed
            },
        );
    let mut evidence = Evidence::new(context.model.clone());
    for (write, pinned, keys) in owed {
        let entity = context.entity(&write.entity)?;
        context.expect_read(entity, &write.key, &keys);
        let query = Wire::query(write.entity.clone()).is_in(write.key.clone(), keys);
        let found = tx.find(current(entity, query, pinned)).await?;
        evidence.read(step, &write.entity, &found.iter().collect::<Vec<_>>())?;
    }
    Ok(evidence)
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
pub(super) struct Evidence {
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
    pub(super) fn new(model: DomainModel) -> Self {
        Self {
            model,
            readings: Vec::new(),
            inserted: Vec::new(),
        }
    }

    /// Holds every object `roots`, a read of `target` at step `step`,
    /// reaches: each root, then what its included relationships reach.
    pub(super) fn read(
        &mut self,
        step: usize,
        target: &str,
        roots: &[Node<Wire>],
    ) -> Result<(), Unassembled> {
        let entity = corpus::entity(&self.model, target)?;
        let mut reached = Vec::new();
        for node in roots {
            reach(entity, node, &mut reached);
        }
        self.readings.push((step, reached));
        Ok(())
    }

    /// The object `write` settles against: the one its `on` names, else its
    /// unit's own insert of it, else its unit's latest writable reading of
    /// it. A read object stands at the Valid-Time instant the write states,
    /// where it states one, and at the version it declares observed, where
    /// it declares one.
    fn source(&self, write: &Write) -> Result<Source, Unassembled> {
        let key = write.key_value();
        let names = |object: parallax::WireObject| object.get(&write.key) == key;
        let pinned = |node: &Node<Wire>| {
            let pin = node.temporal_pin();
            write.valid_from.is_none_or(|start| {
                pin.and_then(|pin| pin.valid_time())
                    .is_none_or(|valid| valid == TemporalCoordinate::At(start))
            })
        };
        let writable = |node: &Node<Wire>| {
            node.temporal_pin()
                .is_none_or(|pin| pin.tx_time() == TemporalCoordinate::Latest)
        };
        let read = |step: Option<usize>| {
            self.readings
                .iter()
                .rev()
                .filter(|(read, _)| step.is_none_or(|step| *read == step))
                .find_map(|(_, nodes)| {
                    nodes.iter().rev().find(|(entity, node)| {
                        *entity == write.entity
                            && names(node.to_wire())
                            && pinned(node)
                            && (step.is_some() || writable(node))
                    })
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
        let source = match &write.on {
            Some(On::Find(step)) => read(Some(*step)),
            Some(On::Insert(pointer)) => inserted(Some(pointer)),
            None => inserted(None).or_else(|| read(None)),
        }
        .ok_or_else(|| format!("no evidence holds the {} row {key:?}", write.entity))?;
        if let (Some(observed), Source::Read(node)) = (&write.observed, &source) {
            let entity = corpus::entity(&self.model, &write.entity)?;
            let version = entity
                .attributes()
                .find(AttributeMetadata::optimistic_locking)
                .and_then(|version| node.to_wire().get(version.name()).cloned());
            if version.as_ref().map(wire::literal) != Some(wire::literal(observed)) {
                return Err(format!(
                    "the {} row {key:?} was read at version {version:?}, not the declared {observed:?}",
                    write.entity
                ));
            }
        }
        Ok(source)
    }
}

/// Pushes `node`, an object of `entity`, onto `reached` under its entity's
/// name and, a family member's, its concrete's besides, then each object a relationship its read included at its path
/// reaches.
fn reach(entity: EntityMetadata<'_>, node: &Node<Wire>, reached: &mut Vec<Reached>) {
    reached.push((entity.identity().to_string(), node.clone()));
    let concrete = match to_value(&node.to_wire()) {
        Ok(JsonValue::Mapping(fields)) => super::concrete_of(entity, &fields).ok(),
        _ => None,
    };
    if let Some(concrete) = concrete.filter(|concrete| concrete.id() != entity.id()) {
        reached.push((concrete.identity().to_string(), node.clone()));
    }
    for relationship in entity.relationships() {
        let target = relationship.target();
        if super::reaches_many(relationship) {
            for related in node.many(relationship.name()).into_iter().flatten() {
                reach(target, &related, reached);
            }
        } else if let Ok(Some(related)) = node.one(relationship.name()) {
            reach(target, &related, reached);
        }
    }
}

/// Hands `write`, the submission at `pointer`, to the verb its form names:
/// a target write with its caller's revision, and any other against what
/// `evidence` holds, which then holds the object an insert answers.
pub(super) async fn submit(
    tx: &TxnContext,
    write: &Write,
    pointer: String,
    evidence: &mut Evidence,
) -> Result<(), Failure> {
    let assign = |draft: &mut WireDraft| write.assign(draft);
    if let Some(condition) = write.condition {
        let key = write.key_value().cloned().unwrap_or(Value::Null);
        let target = || match condition {
            Condition::Version(version) => {
                Wire::if_version(write.entity.clone(), key.clone(), version)
            }
            Condition::TxStart(start) => {
                Wire::if_tx_start(write.entity.clone(), key.clone(), start)
            }
        };
        let window = Window {
            valid_from: write.valid_from,
            until: write.until,
        };
        match write.mutation {
            Mutation::Insert => {
                return Err(Failure::Case("an insertion states no revision".to_owned()));
            }
            Mutation::Amend => window.amend(tx.amend(target().edit(assign))).await?,
            Mutation::Replace => {
                window
                    .replace(tx.replace(target().with(write.payload())))
                    .await?;
            }
            Mutation::Delete => tx.delete(target()).await?,
            Mutation::Terminate => window.terminate(tx.terminate(target())).await?,
        }
        return Ok(());
    }
    if write.mutation == Mutation::Insert {
        let inserted = write.insert(tx).await?;
        evidence
            .inserted
            .push((pointer, write.entity.clone(), inserted));
        return Ok(());
    }
    // A source-backed write starts where its source stands, so it states no
    // start of its own.
    let window = Window {
        valid_from: None,
        until: write.until,
    };
    let source = evidence.source(write)?;
    match (write.mutation, source) {
        (Mutation::Amend, Source::Read(node)) => window.amend(tx.amend(node.edit(assign))).await?,
        (Mutation::Amend, Source::Inserted(inserted)) => {
            window.amend(tx.amend(inserted.edit(assign))).await?;
        }
        (Mutation::Replace, Source::Read(node)) => {
            window.replace(tx.replace(node.edit(assign))).await?;
        }
        (Mutation::Replace, Source::Inserted(inserted)) => {
            window.replace(tx.replace(inserted.edit(assign))).await?;
        }
        (Mutation::Delete, Source::Read(node)) => tx.delete(&node).await?,
        (Mutation::Delete, Source::Inserted(inserted)) => tx.delete(&inserted).await?,
        (Mutation::Terminate, Source::Read(node)) => window.terminate(tx.terminate(&node)).await?,
        (Mutation::Terminate, Source::Inserted(inserted)) => {
            window.terminate(tx.terminate(&inserted)).await?;
        }
        (Mutation::Insert, _) => unreachable!("an insertion was submitted above"),
    }
    Ok(())
}

/// The Valid-Time window a Wire write request takes: the start a target
/// write states and the end any write may state.
struct Window {
    valid_from: Option<Timestamp>,
    until: Option<Timestamp>,
}

impl Window {
    fn amend<'t>(&self, request: parallax::Amend<'t, Wire>) -> parallax::Amend<'t, Wire> {
        let request = match self.valid_from {
            Some(start) => request.valid_from(start),
            None => request,
        };
        match self.until {
            Some(end) => request.until(end),
            None => request,
        }
    }

    fn replace<'t>(&self, request: parallax::Replace<'t, Wire>) -> parallax::Replace<'t, Wire> {
        let request = match self.valid_from {
            Some(start) => request.valid_from(start),
            None => request,
        };
        match self.until {
            Some(end) => request.until(end),
            None => request,
        }
    }

    fn terminate<'t>(
        &self,
        request: parallax::Terminate<'t, Wire>,
    ) -> parallax::Terminate<'t, Wire> {
        let request = match self.valid_from {
            Some(start) => request.valid_from(start),
            None => request,
        };
        match self.until {
            Some(end) => request.until(end),
            None => request,
        }
    }
}

/// The single key attribute of `entity`, the one the conformance adapter
/// finds sources by.
pub(super) fn key(entity: EntityMetadata<'_>) -> Result<AttributeMetadata<'_>, Unassembled> {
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
