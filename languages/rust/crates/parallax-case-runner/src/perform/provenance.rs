//! A keyed write action (`m-case-format` *Keyed write action steps*): `amend`
//! handed an unchanged object whose provenance the step names, arranged
//! through the reads and the write that give it that provenance. The verb runs
//! in an attempt of its own, and what the arrangement called is no part of
//! what the step observes.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use parallax::{AttributeMetadata, EntityMetadata, TxnContext};
use parallax_yaml_json::{JsonValue, Mapping};

use super::Failure;
use super::read::{Delivered, Delivery, Reader};
use super::write_sequence::{Write, default_root, key};
use crate::api_calls::objects::{Object, Writers};
use crate::api_calls::{ReadCall, Row};
use crate::case::Case;
use crate::corpus::{self, Unassembled};
use crate::json::{mapping, member, object, sequence, string, text};
use crate::observations::lifecycle::Call;
use crate::set_up::SetUpCase;

/// What produced the object a step hands its verb.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Provenance {
    /// No read: an attempt that ended inserted it.
    Unmanaged,
    /// A read of the attempt handed it.
    Read,
    /// A read outside every transaction.
    Standalone,
    /// A read of a read-only transaction that has committed.
    ReadOnlyTransaction,
    /// A read of a writable attempt that has committed.
    EarlierAttempt,
}

impl Provenance {
    /// The provenance `step` states, where it hands `amend` a value this
    /// binding can arrange.
    fn of(step: &JsonValue) -> Option<Self> {
        let stated = |name| text(member(step, name));
        match (stated("action"), stated("value"), stated("sourceRead")) {
            ("amend", "unmanaged", "") => Some(Self::Unmanaged),
            ("amend", "thisSource", "") => Some(Self::Read),
            ("amend", "thisSource", "standalone") => Some(Self::Standalone),
            ("amend", "thisSource", "readOnlyTransaction") => Some(Self::ReadOnlyTransaction),
            ("amend", "thisSource", "earlierAttempt") => Some(Self::EarlierAttempt),
            _ => None,
        }
    }
}

/// Every row the model's default write root starts with, which a step's object
/// is the first of, and that root's key.
fn starting(
    case: &Case,
) -> Result<(EntityMetadata<'_>, AttributeMetadata<'_>, Vec<Mapping>), Unassembled> {
    let entity = default_root(case.model()?)?;
    let fixtures = corpus::fixtures(case.root(), case.model_path().unwrap_or_default())?;
    let rows = sequence(fixtures.get(&entity.identity().to_string())).iter();
    let rows = rows.filter_map(|row| match row {
        JsonValue::Mapping(row) => Some(row.clone()),
        _ => None,
    });
    Ok((entity, key(entity)?, rows.collect()))
}

/// The Object Query of the read arranging the object `step` hands its verb,
/// where a read arranges it: the first row of the model's default write root,
/// by its key.
pub(crate) fn arranging_read(
    case: &Case,
    step: &JsonValue,
) -> Result<Option<JsonValue>, Unassembled> {
    if Provenance::of(step).is_none_or(|provenance| provenance == Provenance::Unmanaged) {
        return Ok(None);
    }
    let (entity, key, rows) = starting(case)?;
    let value = rows
        .first()
        .and_then(|row| row.get(key.name()))
        .ok_or_else(|| format!("{} starts with no row to read", entity.identity()))?;
    let path = string(format!("{}.{}", entity.identity(), key.name()));
    let equal = object([("path", path), ("value", value.clone())]);
    Ok(Some(object([
        ("target", string(entity.identity().to_string())),
        ("predicate", object([("eq", equal)])),
    ])))
}

/// The insertion of an object like the first row of the model's default write
/// root, under a key no row starts with.
fn insertion(case: &Case) -> Result<Write, Unassembled> {
    let (entity, key, rows) = starting(case)?;
    let taken = rows.iter().filter_map(|row| match row.get(key.name()) {
        Some(JsonValue::Integer(taken)) => taken.as_i64(),
        _ => None,
    });
    let (Some(row), Some(last)) = (rows.first(), taken.max()) else {
        return Err(format!(
            "{} starts with no row under an integer key",
            entity.identity()
        ));
    };
    let owned = |name: &str| {
        let attribute = entity.attribute(name);
        attribute.is_some_and(|attribute| attribute.optimistic_locking())
    };
    let row = object(
        row.iter()
            .filter(|(name, _)| *name != key.name() && !owned(name))
            .map(|(name, value)| (name, value.clone()))
            .chain([(key.name(), JsonValue::Integer((last + 1).into()))]),
    );
    let entry = mapping([
        ("mutation", string("insert")),
        ("entity", string(entity.identity().to_string())),
        ("row", row),
    ]);
    let mut writes = Write::parse(case.model()?, &entry)?;
    writes
        .pop()
        .ok_or_else(|| "an insertion states no row".to_owned())
}

/// What a step's verb answered, less what arranging its object did.
pub(crate) struct Amended {
    /// The code of the refusal the verb raised.
    pub(crate) refused: Option<&'static str>,
    pub(crate) calls: Vec<Call>,
    /// How many calls the arrangement made.
    pub(crate) arranging: usize,
    /// Whether every table holds the rows it held before the step, where the
    /// step ran on a database.
    pub(crate) unchanged: Option<bool>,
}

/// The one object `delivered` answers.
fn one(delivered: Delivered<Rc<dyn Object>>) -> Result<Rc<dyn Object>, Failure> {
    let [object] = <[_; 1]>::try_from(delivered.answered()?)
        .map_err(|read| format!("the arranging read answered {} rows", read.len()))?;
    Ok(object)
}

/// The read arranging a step's object, and the Object Query it states.
struct Arranging<'a> {
    call: &'a dyn ReadCall,
    stated: &'a JsonValue,
    writers: &'a Rc<Writers>,
}

impl Arranging<'_> {
    async fn read(&self, reader: Reader<'_>) -> Result<Rc<dyn Object>, Failure> {
        let Self {
            call,
            stated,
            writers,
        } = self;
        one(call
            .deliver(stated, reader, Delivery::Whole, writers)
            .await?)
    }
}

/// An object an attempt inserted and then abandoned.
async fn abandoned(
    set_up: &SetUpCase<'_>,
    writers: &Rc<Writers>,
) -> Result<Rc<dyn Object>, Failure> {
    let insertion = insertion(set_up.case)?;
    let writer = writers.of(&insertion.entity)?;
    let held = RefCell::new(None);
    let abandoned = set_up
        .scoped
        .transact(async |tx| -> Result<(), Failure> {
            let inserted = writer.insert(tx, &insertion, writers)?.await?;
            held.replace(Some(inserted));
            Err(Failure::Case(ABANDONED.to_owned()))
        })
        .await;
    match (abandoned, held.into_inner()) {
        (Err(Failure::Case(message)), Some(inserted)) if message == ABANDONED => Ok(inserted),
        (Err(failure), _) => Err(failure),
        (Ok(()), _) => unreachable!("the attempt answers an error"),
    }
}

/// What an attempt arranging an insertion ends with.
const ABANDONED: &str = "the arranging attempt is abandoned";

/// Hands `amend` the object of the provenance `step` states, unchanged. `read`
/// is the call of the read that arranges it, and the Object Query it states,
/// where one does.
pub(crate) async fn amend(
    set_up: &SetUpCase<'_>,
    writers: &Rc<Writers>,
    step: &JsonValue,
    read: Option<(&dyn ReadCall, &JsonValue)>,
) -> Result<Amended, Failure> {
    let provenance = Provenance::of(step)
        .ok_or_else(|| format!("Rust hands no verb the value a step like {step:?} states"))?;
    let reading = || {
        let (call, stated) = read.ok_or_else(|| "no read arranges the step".to_owned())?;
        Ok::<_, Unassembled>(Arranging {
            call,
            stated,
            writers,
        })
    };
    let before = set_up.stored().await?;
    let start = set_up.ledger.mark();
    let scope = &set_up.scoped;
    let outside = match provenance {
        Provenance::Read => None,
        Provenance::Unmanaged => Some(abandoned(set_up, writers).await?),
        Provenance::Standalone => Some(reading()?.read(Reader::Scope(scope)).await?),
        Provenance::ReadOnlyTransaction => {
            let reading = reading()?;
            let read = scope.read_only(async |tx| reading.read(Reader::ReadOnly(tx)).await);
            Some(read.await?)
        }
        Provenance::EarlierAttempt => {
            let reading = reading()?;
            let read = scope.transact(async |tx| reading.read(Reader::Writable(tx)).await);
            Some(read.await?)
        }
    };
    let arranged = Cell::new(start);
    let refused = scope
        .transact(async |tx: &TxnContext| -> Result<_, Failure> {
            let object = match &outside {
                Some(object) => Rc::clone(object),
                None => reading()?.read(Reader::Writable(tx)).await?,
            };
            arranged.set(set_up.ledger.mark());
            match object.edit(&Row::default())?.amend(tx, None)?.await {
                Ok(()) => Ok(None),
                Err(Failure::Parallax(refusal)) => Ok(Some(refusal.code())),
                Err(failure) => Err(failure),
            }
        })
        .await?;
    let calls = set_up.ledger.since(arranged.get());
    let after = set_up.stored().await?;
    Ok(Amended {
        refused,
        calls,
        arranging: arranged.get() - start,
        unchanged: before.is_some().then(|| before == after),
    })
}
