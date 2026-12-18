//! Write payloads: the value a write statement binds for each step it
//! submits, taken from the step's key and stated fields, its milestone's
//! endpoints and the starting state its address and gate compare.

use crate::model::{EntityMetadata, FieldPosition};
use crate::planned_step::PlannedStep;
use crate::row::RowValue;
use crate::temporal_read::TemporalBound;
use crate::value::Value;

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
        .or_else(|| step.row().scalar(field))
        .cloned()
        .unwrap_or(Value::Null)
}

/// The JSON text of the document `step` states for `field`, a value object
/// or a scalar collection stored in a structured column of its own: none
/// for SQL NULL.
pub(crate) fn field_document(
    entity: EntityMetadata<'_>,
    step: &PlannedStep,
    field: FieldPosition,
) -> Option<String> {
    #[expect(clippy::expect_used, reason = "only a row-owning entity is written")]
    let mapping = entity
        .mapping()
        .expect("a write addresses a row-owning entity");
    let shape = mapping.shape(field);
    step.row().get(field).and_then(|value| shape.encode(value))
}

/// The JSON object of the fields `step` states that its entity's shared
/// document holds, in the document's field order: an insertion's every
/// one, after them the keys no field declares that a temporal successor
/// carries from its predecessor, or an update's assigned ones.
pub(crate) fn shared_document(entity: EntityMetadata<'_>, step: &PlannedStep) -> Option<String> {
    let shared = entity.mapping()?.shared_document()?;
    let row = step.row();
    let stated = shared
        .fields
        .iter()
        .enumerate()
        .filter_map(|(index, &field)| row.get(field).map(|value| (index, value)));
    Some(shared.shape.encode(stated, row.undeclared()))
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
        Some(RowValue::Field(_)) | None => None,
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
