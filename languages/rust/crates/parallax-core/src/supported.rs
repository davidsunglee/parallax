//! What this build filters and sorts on: a filter or a Sort Key names no
//! field a document holds.

use crate::error::{Error, ErrorKind};
use crate::model::{EntityMetadata, FieldPosition};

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

/// The refusal of a filter or a Sort Key reaching into a document of
/// `entity`.
pub(crate) fn unsupported(entity: EntityMetadata<'_>) -> Error {
    Error::new(
        ErrorKind::Usage,
        "entity-shape-unsupported",
        format!(
            "this build does not filter or sort on a field a document of {} holds",
            entity.identity()
        ),
    )
}
