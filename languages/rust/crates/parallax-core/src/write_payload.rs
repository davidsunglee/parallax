//! Write payloads: the value a write statement binds for each step it
//! submits, taken from the step's key and stated members and the version
//! its gate compares.

use crate::model::{EntityMetadata, MemberPosition};
use crate::planned_step::PlannedStep;
use crate::value::Value;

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

/// The version `step`'s gate compares, in the version member's type.
pub(crate) fn observed_version(entity: EntityMetadata<'_>, step: &PlannedStep) -> Value {
    step.gate()
        .and_then(|(version, start)| start.value(entity.member(version).neutral_type()))
        .unwrap_or(Value::Null)
}
