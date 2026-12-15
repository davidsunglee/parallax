//! Write payloads: the value a write statement binds for each step it
//! submits, taken from the step's key and stated members, its milestone's
//! endpoints and the starting state its address and gate compare.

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
/// endpoint of the milestone the step opens or the end a close assigns, a
/// start as an instant; none for any other member.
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

/// What a gated `step` starts from, which its gate compares: a versioned
/// row's version in the version member's type, or a milestone's
/// Transaction-Time start.
pub(crate) fn starting(entity: EntityMetadata<'_>, step: &PlannedStep) -> Value {
    let version = step
        .gate()
        .zip(step.starting_version())
        .and_then(|(gate, version)| version.value(entity.member(gate).neutral_type()));
    let tx_start = step.starting_tx_start().map(Value::Timestamp);
    version.or(tx_start).unwrap_or(Value::Null)
}
