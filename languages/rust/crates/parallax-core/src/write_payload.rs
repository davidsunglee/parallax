//! Write payloads: the value a write statement binds for each step it
//! submits, taken from the step's key and stated members, its opened
//! milestone's endpoints and the version its gate compares.

use crate::model::{EntityMetadata, MemberPosition};
use crate::planned_step::PlannedStep;
use crate::temporal_read::TemporalBound;
use crate::value::{RowValue, Value};

/// The value `step` holds for `member`: its key's, for a key member, and
/// the one it states for any other.
pub(crate) fn member_value(
    entity: EntityMetadata<'_>,
    step: &PlannedStep,
    member: MemberPosition,
) -> Value {
    entity
        .key_members()
        .position(|key_member| key_member == member)
        .map(|index| &step.key().values()[index])
        .or_else(|| step.row().get(member))
        .cloned()
        .unwrap_or(Value::Null)
}

/// The endpoint `step` holds for `member` where it names an As-Of Axis
/// endpoint of the milestone the step opens, a start as an instant; none
/// for any other member.
pub(crate) fn member_bound(
    entity: EntityMetadata<'_>,
    step: &PlannedStep,
    member: MemberPosition,
) -> Option<TemporalBound> {
    match step.row().row_value(entity, member) {
        Some(RowValue::TemporalBound(bound)) => Some(bound),
        Some(RowValue::Value(_)) | None => None,
    }
}

/// The version `step`'s gate compares, in the version member's type.
pub(crate) fn observed_version(entity: EntityMetadata<'_>, step: &PlannedStep) -> Value {
    step.gate()
        .and_then(|(version, start)| start.value(entity.member(version).neutral_type()))
        .unwrap_or(Value::Null)
}
