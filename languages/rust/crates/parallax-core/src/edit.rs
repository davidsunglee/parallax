//! Edits: the row an amendment writes holds the edited object's key and the
//! members its edit assigns, and leaves every other member absent, so the
//! write keeps the complement as stored.

use crate::model::EntityMetadata;
use crate::value::{EntityRow, Value};

/// The row an edit assigning `assigned` to the object `source` holds
/// writes.
pub(crate) fn edited(
    entity: EntityMetadata<'_>,
    source: &EntityRow,
    assigned: EntityRow,
) -> EntityRow {
    keyed(entity, source).overlaid(assigned)
}

/// `row` with only its key members present.
pub(crate) fn keyed(entity: EntityMetadata<'_>, row: &EntityRow) -> EntityRow {
    entity.key_members().fold(
        EntityRow::absent(entity.attributes().count()),
        |keyed, key| keyed.with(key, row.get(key).cloned().unwrap_or(Value::Null)),
    )
}
