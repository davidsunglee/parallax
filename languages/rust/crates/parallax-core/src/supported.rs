//! What this build reads and writes: an entity whose rows are one table's
//! columns, of scalar values for a member of an inheritance family or a
//! temporal entity, under any temporal profile, and of value objects and
//! scalar collections too for a standalone non-temporal entity.

use crate::error::{Error, ErrorKind};
use crate::model::{EntityMetadata, Multiplicity, StorageLayout, Temporality};

/// Refuses an entity a read cannot reach, as its root or through a
/// relationship, itself or through a concrete whose rows it decodes: one
/// whose rows [`columns`] refuses.
pub(crate) fn readable(entity: EntityMetadata<'_>) -> Result<(), Error> {
    columns(entity)?;
    entity
        .concretes()
        .try_for_each(columns)
        .map_err(|_| unsupported(entity))
}

/// Refuses an entity a write cannot name: one whose rows [`columns`]
/// refuses. A family member's writes the family's own protocol judges.
pub(crate) fn write_target(entity: EntityMetadata<'_>) -> Result<(), Error> {
    columns(entity)
}

/// Refuses an entity whose rows are not one table's columns, and one with
/// a value object or a scalar collection that is a member of an
/// inheritance family or temporal.
fn columns(entity: EntityMetadata<'_>) -> Result<(), Error> {
    let scalar = entity.value_objects().next().is_none()
        && entity
            .attributes()
            .all(|attribute| attribute.multiplicity() == Multiplicity::One);
    let standalone =
        entity.inheritance().is_none() && entity.temporality() == Temporality::Nontemporal;
    let admitted = *entity.storage() == StorageLayout::Columns && (scalar || standalone);
    admitted.then_some(()).ok_or_else(|| unsupported(entity))
}

/// The refusal of `entity`, whose rows this build does not read or write,
/// or whose value object a filter names.
pub(crate) fn unsupported(entity: EntityMetadata<'_>) -> Error {
    Error::new(
        ErrorKind::Usage,
        "entity-shape-unsupported",
        format!(
            "this build does not support {} here: it reads and writes value objects and scalar \
             collections only in columns of a standalone non-temporal entity, and filters on \
             no value object",
            entity.identity()
        ),
    )
}
