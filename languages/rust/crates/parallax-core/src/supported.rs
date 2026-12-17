//! What this build reads and writes: an entity whose rows are one table's
//! columns of scalar values, under any temporal profile, and for a
//! non-temporal entity, value objects and scalar collections in columns of
//! their own or in a shared document too, standalone or a member of an
//! inheritance family. A filter or a Sort Key names no field a document
//! holds.

use crate::error::{Error, ErrorKind};
use crate::model::{EntityMetadata, FieldPosition, Multiplicity, StorageLayout, Temporality};

/// Refuses an entity a read cannot reach, as its root or through a
/// relationship, itself or through a concrete whose rows it decodes: one
/// whose rows [`stored`] refuses.
pub(crate) fn readable(entity: EntityMetadata<'_>) -> Result<(), Error> {
    stored(entity)?;
    entity
        .concretes()
        .try_for_each(stored)
        .map_err(|_| unsupported(entity))
}

/// Refuses an entity a write cannot name: one whose rows [`stored`]
/// refuses. A family member's writes the family's own protocol judges.
pub(crate) fn write_target(entity: EntityMetadata<'_>) -> Result<(), Error> {
    stored(entity)
}

/// Refuses a filter or a Sort Key naming `field` of `entity` where a
/// document holds it: a value object's field, or a field its shared
/// document holds, in any concrete at or below it.
pub(crate) fn filterable(entity: EntityMetadata<'_>, field: FieldPosition) -> Result<(), Error> {
    let resident = entity
        .concretes()
        .filter_map(|concrete| concrete.mapping())
        .any(|mapping| mapping.resident(field).is_some());
    (!resident).then_some(()).ok_or_else(|| unsupported(entity))
}

/// Refuses a temporal entity whose rows are not one table's columns of
/// scalar values.
fn stored(entity: EntityMetadata<'_>) -> Result<(), Error> {
    let scalar = entity.value_objects().next().is_none()
        && entity
            .attributes()
            .all(|attribute| attribute.multiplicity() == Multiplicity::One)
        && *entity.storage() == StorageLayout::Columns;
    let admitted = scalar || entity.temporality() == Temporality::Nontemporal;
    admitted.then_some(()).ok_or_else(|| unsupported(entity))
}

/// The refusal of `entity`, whose rows this build does not read or write,
/// or whose document a filter or a Sort Key reaches into.
pub(crate) fn unsupported(entity: EntityMetadata<'_>) -> Error {
    Error::new(
        ErrorKind::Usage,
        "entity-shape-unsupported",
        format!(
            "this build does not support {} here: it reads and writes value objects, scalar \
             collections and shared documents only for a non-temporal entity, and filters and \
             sorts on no field a document holds",
            entity.identity()
        ),
    )
}
