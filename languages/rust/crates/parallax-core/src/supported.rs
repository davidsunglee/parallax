//! What this build reads and writes: an entity whose rows are one table's
//! columns of scalar values, which a table-per-hierarchy family shares
//! among its concrete subtypes.

use crate::error::{Error, ErrorKind};
use crate::model::{EntityMetadata, Multiplicity, StorageLayout, Temporality};

/// Refuses an entity whose rows are more than one plain table's columns of
/// scalar values: a family member, a temporal entity, or one with value
/// objects, scalar collections or a document storage policy.
pub(crate) fn plain(entity: EntityMetadata<'_>) -> Result<(), Error> {
    admitted(entity, |_| false)
}

/// Refuses an entity a read cannot start from, itself or through a concrete
/// whose rows it decodes: one [`plain`] refuses, but for a member of a
/// table-per-hierarchy family, and a dormant family member, at or below
/// which the model composes no concrete subtype, so that its read issues no
/// statement.
pub(crate) fn read_root(entity: EntityMetadata<'_>) -> Result<(), Error> {
    let readable = |member: EntityMetadata<'_>| {
        member.placement().is_some_and(|placement| {
            placement.table_per_hierarchy() || placement.concretes().next().is_none()
        })
    };
    admitted(entity, readable)?;
    entity
        .concretes()
        .try_for_each(|concrete| admitted(concrete, readable))
        .map_err(|_| unsupported(entity))
}

/// Refuses an entity a write cannot name: one [`plain`] refuses, but for a
/// member of a table-per-hierarchy family, whose writes the family's own
/// protocol judges.
pub(crate) fn write_target(entity: EntityMetadata<'_>) -> Result<(), Error> {
    admitted(entity, |entity| {
        entity
            .placement()
            .is_some_and(|placement| placement.table_per_hierarchy())
    })
}

/// Refuses an entity whose rows are not one table's columns of scalar
/// values, or that belongs to a family `family` does not admit.
fn admitted(
    entity: EntityMetadata<'_>,
    family: impl FnOnce(EntityMetadata<'_>) -> bool,
) -> Result<(), Error> {
    let admitted = (entity.inheritance().is_none() || family(entity))
        && entity.temporality() == Temporality::Nontemporal
        && entity.value_objects().next().is_none()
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
