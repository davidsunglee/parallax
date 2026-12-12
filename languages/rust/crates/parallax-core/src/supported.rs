//! What this build reads and writes: an entity whose rows are one table's
//! columns of scalar values, a member of an inheritance family storing its
//! concrete subtypes' rows so.

use crate::error::{Error, ErrorKind};
use crate::inheritance::ConcreteSelection;
use crate::model::{DomainModel, EntityMetadata, Multiplicity, StorageLayout, Temporality};

/// Refuses an entity a read cannot reach, itself or through a concrete
/// whose rows it decodes: a temporal entity, or one with value objects,
/// scalar collections or a document storage policy.
pub(crate) fn read_root(entity: EntityMetadata<'_>) -> Result<(), Error> {
    admitted(entity)?;
    entity
        .concretes()
        .try_for_each(admitted)
        .map_err(|_| unsupported(entity))
}

/// Refuses an entity a write cannot name: one [`read_root`] refuses itself.
/// A family member's writes the family's own protocol judges.
pub(crate) fn write_target(entity: EntityMetadata<'_>) -> Result<(), Error> {
    admitted(entity)
}

/// Refuses a read of `selection` that must take a shared row lock where
/// the concretes it selects are stored in tables of their own: a database
/// takes no lock on the union that reads them, and the lock cannot be left
/// out, since it is what licenses a later write of a row it reads.
pub(crate) fn locking_read(
    model: &DomainModel,
    selection: &ConcreteSelection,
) -> Result<(), Error> {
    let entity = model.entity_by_id(selection.entity);
    let one_table = selection.concretes.len() <= 1
        || entity
            .placement()
            .is_none_or(|placement| placement.table_per_hierarchy());
    one_table.then_some(()).ok_or_else(|| {
        Error::new(
            ErrorKind::Usage,
            "inheritance-locking-read-unsupported",
            format!(
                "a read of {} under a shared row lock spans the tables of several concrete \
                 subtypes, whose union this build cannot lock",
                entity.identity()
            ),
        )
    })
}

/// Refuses an entity whose rows are not one table's columns of scalar
/// values.
fn admitted(entity: EntityMetadata<'_>) -> Result<(), Error> {
    let admitted = entity.temporality() == Temporality::Nontemporal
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
