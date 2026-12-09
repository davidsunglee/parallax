//! What this build reads and writes: an entity whose rows are one plain
//! table's columns of values the port carries.

use crate::error::{Error, ErrorKind};
use crate::model::{EntityMetadata, Multiplicity, StorageLayout, Temporality};
use crate::neutral_type::NeutralType;

/// Whether the port carries the member's values: one value of a scalar type
/// its cells hold.
fn carried(neutral_type: NeutralType, multiplicity: Multiplicity) -> bool {
    multiplicity == Multiplicity::One
        && matches!(
            neutral_type,
            NeutralType::Boolean
                | NeutralType::Int32
                | NeutralType::Int64
                | NeutralType::Float32
                | NeutralType::Float64
                | NeutralType::String
        )
}

/// Refuses an entity whose rows are more than one plain table's columns of
/// carried values: a family member, a temporal or versioned entity, or one
/// with value objects or a document storage policy.
pub(crate) fn plain(entity: EntityMetadata<'_>) -> Result<(), Error> {
    let plain = entity.inheritance().is_none()
        && entity.temporality() == Temporality::Nontemporal
        && entity.version().is_none()
        && entity.value_objects().next().is_none()
        && *entity.storage() == StorageLayout::Columns
        && entity
            .attributes()
            .all(|attribute| carried(attribute.neutral_type(), attribute.multiplicity()));
    plain.then_some(()).ok_or_else(|| {
        Error::new(
            ErrorKind::Usage,
            "entity-shape-unsupported",
            format!(
                "{} is not a plain entity of scalar members, which is all this build reads and writes",
                entity.identity()
            ),
        )
    })
}
