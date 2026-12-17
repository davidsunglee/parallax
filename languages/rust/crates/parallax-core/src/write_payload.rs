//! Write payloads: the value a write statement binds for each step it
//! submits, taken from the step's key and stated fields, its milestone's
//! endpoints and the starting state its address and gate compare.

use crate::model::{EntityMetadata, FieldPosition};
use crate::planned_step::PlannedStep;
use crate::temporal_read::TemporalBound;
use crate::value::{RowValue, Value};

/// The value `step` holds for `field`: its key's, for a key field, and
/// the one it states for any other.
pub(crate) fn field_value(
    entity: EntityMetadata<'_>,
    step: &PlannedStep,
    field: FieldPosition,
) -> Value {
    entity
        .key_fields()
        .position(|key_field| key_field == field)
        .map(|index| &step.key().values()[index])
        .or_else(|| step.row().get(field))
        .cloned()
        .unwrap_or(Value::Null)
}

/// The endpoint `step` holds for `field` where it names an As-Of Axis
/// endpoint of the milestone the step opens or the end a close assigns, a
/// start as an instant; none for any other field.
pub(crate) fn field_bound(
    entity: EntityMetadata<'_>,
    step: &PlannedStep,
    field: FieldPosition,
) -> Option<TemporalBound> {
    match step.row().row_value(entity, field) {
        Some(RowValue::TemporalBound(bound)) => Some(bound),
        Some(RowValue::Value(_)) | None => None,
    }
}

/// What a gated `step` starts from, which its gate compares: a versioned
/// row's version in the version field's type, or a milestone's
/// Transaction-Time start.
pub(crate) fn starting(entity: EntityMetadata<'_>, step: &PlannedStep) -> Value {
    let version = step
        .gate()
        .zip(step.starting_version())
        .and_then(|(gate, version)| version.value(entity.field(gate).neutral_type()));
    let tx_start = step.starting_tx_start().map(Value::Timestamp);
    version.or(tx_start).unwrap_or(Value::Null)
}
