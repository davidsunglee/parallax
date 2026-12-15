//! What this build reads and writes: an entity whose rows are one table's
//! columns of scalar values, a member of an inheritance family storing its
//! concrete subtypes' rows so. A temporal entity it reads wherever a read
//! reaches it, and inserts standing alone, writing it no other way.

use crate::error::{Error, ErrorKind};
use crate::model::{EntityMetadata, Multiplicity, StorageLayout, Temporality};

/// Refuses an entity a read cannot reach, as its root or through a
/// relationship, itself or through a concrete whose rows it decodes: one
/// with value objects, scalar collections or a document storage policy.
pub(crate) fn readable(entity: EntityMetadata<'_>) -> Result<(), Error> {
    columns(entity)?;
    entity
        .concretes()
        .try_for_each(columns)
        .map_err(|_| unsupported(entity))
}

/// Refuses an entity an insertion cannot name: a temporal one in an
/// inheritance family, or one whose rows are not one table's columns of
/// scalar values. A family member's writes the family's own protocol
/// judges.
pub(crate) fn insertion_target(entity: EntityMetadata<'_>) -> Result<(), Error> {
    columns(entity)?;
    temporal_alone(entity)
        .then_some(())
        .ok_or_else(|| unsupported(entity))
}

/// Refuses an entity a write of an existing object cannot name: a temporal
/// one, or one whose rows are not one table's columns of scalar values.
pub(crate) fn write_target(entity: EntityMetadata<'_>) -> Result<(), Error> {
    columns(entity)?;
    nontemporal(entity)
        .then_some(())
        .ok_or_else(|| unsupported(entity))
}

fn nontemporal(entity: EntityMetadata<'_>) -> bool {
    entity.temporality() == Temporality::Nontemporal
}

/// Whether `entity` is non-temporal or stands in no inheritance family, as
/// every temporal entity this build inserts does.
fn temporal_alone(entity: EntityMetadata<'_>) -> bool {
    nontemporal(entity) || entity.inheritance().is_none()
}

/// Refuses an entity whose rows are not one table's columns of scalar
/// values.
fn columns(entity: EntityMetadata<'_>) -> Result<(), Error> {
    let admitted = entity.value_objects().next().is_none()
        && *entity.storage() == StorageLayout::Columns
        && entity
            .attributes()
            .all(|attribute| attribute.multiplicity() == Multiplicity::One);
    admitted.then_some(()).ok_or_else(|| unsupported(entity))
}

/// The refusal of `entity`, whose rows are not one plain table's columns of
/// scalar values.
pub(crate) fn unsupported(entity: EntityMetadata<'_>) -> Error {
    Error::new(
        ErrorKind::Usage,
        "entity-shape-unsupported",
        format!(
            "{} is not a plain entity of scalar members, which is all this build reads and writes",
            entity.identity()
        ),
    )
}
