//! The judgment of a keyed write against the model: its target, its
//! stated key and revision, and the field its gate compares.

use crate::concurrency::{Concurrency, VersionSource};
use crate::error::{Error, ErrorKind};
use crate::inheritance::judge_write;
use crate::model::{EntityMetadata, FieldPosition, PersistenceMode, Temporality};
use crate::supported::write_target;
use crate::temporal_read::{TemporalCoordinate, TemporalInterval, TemporalPin};
use crate::temporal_write::SegmentEffect;
use crate::value::ObjectKey;

use super::preparation::{address, assignments, replacement};
use super::{AuthoredFields, StatedKey, StatedRevision, WriteIntent, WriteKind};

/// The field a write of an existing row of `entity` gates on under
/// `preference`, where its strategy gates: the version field, or a
/// temporal entity's Transaction-Time start.
pub(super) fn gate(entity: EntityMetadata<'_>, preference: Concurrency) -> Option<FieldPosition> {
    match entity.version_source() {
        VersionSource::Explicit(field) | VersionSource::TransactionTime(field) => {
            entity.gates(preference).then_some(field)
        }
        VersionSource::Unversioned => None,
    }
}

/// Refuses a write through a value whose read stood at a finite instant of
/// Transaction Time: the past a database knew is never rewritten.
pub(super) fn pinned(entity: EntityMetadata<'_>, pin: Option<TemporalPin>) -> Result<(), Error> {
    match pin.map(|pin| pin.tx_time()) {
        Some(TemporalCoordinate::At(instant)) => Err(Error::new(
            ErrorKind::Usage,
            "transaction-time-pin-read-only",
            format!(
                "{}: the write's source was read at the finite Transaction-Time instant \
                 {instant}, which is read-only: the past the database knew is never rewritten; \
                 read the current milestone to write it",
                entity.identity()
            ),
        )),
        Some(TemporalCoordinate::Latest) | None => Ok(()),
    }
}

/// What a judged write of an existing object asks of it: the change it
/// makes, what it does to the object, which states the fields it assigns
/// beside the object's key, and the Valid-Time window it does it over.
#[derive(Debug)]
pub struct KeyedChange {
    pub(super) kind: WriteKind,
    pub(super) effect: SegmentEffect,
    pub(super) window: Option<TemporalInterval>,
}

/// Judges a write of the object of `entity` that `key` names against the
/// model alone. It holds no read, buffer or port, so it issues no statement.
/// It judges first whether the target admits a write, a read-only family
/// admitting none, then the key, then the payload's subtype shape and field
/// names before any of its values. Every write of an existing object the
/// unit of work prepares crosses this judgment. Answers what the write asks,
/// or `None` for an amendment that assigns nothing.
///
/// # Errors
///
/// The first rule the write breaks, in the order above.
pub fn judge_keyed(
    entity: EntityMetadata<'_>,
    key: StatedKey,
    intent: WriteIntent<'_>,
) -> Result<Option<KeyedChange>, Error> {
    keyed(entity, || address(entity, key), || Ok(None), intent).map(|(_, change)| change)
}

/// Judges a write of an existing object of `entity`: its target and
/// profile, then the Valid-Time window `windowed` judges, then the object
/// `addressed` names, then what `intent` asks of it.
pub(super) fn keyed(
    entity: EntityMetadata<'_>,
    addressed: impl FnOnce() -> Result<ObjectKey, Error>,
    windowed: impl FnOnce() -> Result<Option<TemporalInterval>, Error>,
    intent: WriteIntent<'_>,
) -> Result<(ObjectKey, Option<KeyedChange>), Error> {
    writable(entity)?;
    write_target(entity)?;
    profiled(entity, &intent)?;
    let window = windowed()?;
    let key = addressed()?;
    let key_name = Some(entity.primary_key().name());
    let change = match intent {
        WriteIntent::Amend(payload) => {
            let payload = payload(entity)?;
            family_judged(entity, Some(&payload), key_name)?;
            let row = assignments(entity, payload)?;
            let assigns = row.present().next().is_some();
            assigns.then_some(KeyedChange {
                kind: WriteKind::Update,
                effect: SegmentEffect::Assign(row),
                window,
            })
        }
        WriteIntent::Replace(payload) => {
            let payload = payload(entity)?;
            family_judged(entity, Some(&payload), key_name)?;
            let row = replacement(entity, &key, payload)?;
            Some(KeyedChange {
                kind: WriteKind::Update,
                effect: SegmentEffect::Replace(row),
                window,
            })
        }
        WriteIntent::Delete | WriteIntent::Terminate => {
            family_judged(entity, None, key_name)?;
            Some(KeyedChange {
                kind: WriteKind::Delete,
                effect: SegmentEffect::Destroy,
                window,
            })
        }
    };
    Ok((key, change))
}

/// Refuses a removal that does not fit `entity`'s temporal profile: a
/// deletion of a temporal object, whose history a termination keeps, and a
/// termination of a non-temporal one, which has no milestone to end.
pub(super) fn profiled(entity: EntityMetadata<'_>, intent: &WriteIntent<'_>) -> Result<(), Error> {
    let temporal = entity.temporality() != Temporality::Nontemporal;
    let why = match intent {
        WriteIntent::Delete if temporal => {
            "is temporal, so no deletion removes its history: terminate it instead"
        }
        WriteIntent::Terminate if !temporal => {
            "is not temporal, so it has no milestone to terminate: delete it instead"
        }
        _ => return Ok(()),
    };
    Err(Error::new(
        ErrorKind::Usage,
        "write-instruction-invalid",
        format!("{} {why}", entity.identity()),
    ))
}

/// The object a stated target of `entity` names by `key`, refused where
/// `entity` has no revision of the kind its caller states: an explicit
/// version, or a temporal milestone's Transaction-Time start.
pub(super) fn conditioned(
    entity: EntityMetadata<'_>,
    key: StatedKey,
    revision: StatedRevision,
) -> Result<ObjectKey, Error> {
    let key = address(entity, key)?;
    let temporal = entity.temporality() != Temporality::Nontemporal;
    let why = match revision {
        StatedRevision::Version(_) if entity.version_field().is_some() => return Ok(key),
        StatedRevision::TxStart(_) if temporal => return Ok(key),
        StatedRevision::Version(_) if temporal => {
            "has no version a caller could state: a stated target of a temporal object states \
             the Transaction-Time start of its current milestone"
        }
        StatedRevision::Version(_) => {
            "has no version a caller could state, so no write can tell a change since its \
             caller's read: write it through a read of this transaction instead"
        }
        StatedRevision::TxStart(_) => {
            "is not temporal, so it has no Transaction-Time start a caller could state"
        }
    };
    Err(Error::new(
        ErrorKind::Usage,
        "write-instruction-invalid",
        format!("{} {why}", entity.identity()),
    ))
}

/// Refuses a write to an entity whose persistence mode admits no write.
pub(super) fn writable(entity: EntityMetadata<'_>) -> Result<(), Error> {
    if entity.persistence() == PersistenceMode::ReadOnly {
        return Err(Error::new(
            ErrorKind::Usage,
            "read-only-write-target",
            format!("{} is read-only and admits no write", entity.identity()),
        ));
    }
    Ok(())
}

/// Judges a write of `fields` to `entity` under its family's write
/// protocol: their names, whether their author named or positioned them,
/// with `key` beside them where the write states its key apart from them.
pub(super) fn family_judged(
    entity: EntityMetadata<'_>,
    fields: Option<&AuthoredFields>,
    key: Option<&str>,
) -> Result<(), Error> {
    let names: Option<Vec<&str>> = fields.map(|fields| {
        let authored: Vec<&str> = match fields {
            AuthoredFields::ByPosition(fields) => fields
                .iter()
                .map(|&(field, _)| entity.field_at(field).name())
                .collect(),
            AuthoredFields::ByName(fields) => {
                fields.iter().map(|(name, _)| name.as_str()).collect()
            }
        };
        authored.into_iter().chain(key).collect()
    });
    judge_write(entity, names.as_deref())
}
