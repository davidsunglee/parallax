//! What this build reads and writes: an entity whose rows are one plain
//! table's columns of scalar values.

use crate::error::{Error, ErrorKind};
use crate::model::{EntityMetadata, Multiplicity, StorageLayout, Temporality};

/// Refuses an entity whose rows are more than one plain table's columns of
/// scalar values: a family member, a temporal entity, or one with value
/// objects, scalar collections or a document storage policy.
pub(crate) fn plain(entity: EntityMetadata<'_>) -> Result<(), Error> {
    let plain = entity.inheritance().is_none()
        && entity.temporality() == Temporality::Nontemporal
        && entity.value_objects().next().is_none()
        && *entity.storage() == StorageLayout::Columns
        && entity
            .attributes()
            .all(|attribute| attribute.multiplicity() == Multiplicity::One);
    plain.then_some(()).ok_or_else(|| unsupported(entity))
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
