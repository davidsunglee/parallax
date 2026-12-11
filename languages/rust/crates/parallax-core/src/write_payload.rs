//! Write payloads: the value each placeholder of a write statement binds,
//! taken from the keys and stated values of the steps the statement submits
//! and the versions their gates compare.

use crate::model::{EntityMetadata, MemberPosition};
use crate::planned_step::{Bound, PlannedStep};
use crate::port::Bind;
use crate::value::Value;

/// The bind of each of `bound` for the statement submitting `steps`: the
/// value they hold for a member, the array of the values each holds for
/// one, or the version a gate compares, in the version member's width, alone
/// or as the array of each step's. A key member's value is its step's key's,
/// and any other member's is the one its step states.
pub(crate) fn binds(
    entity: EntityMetadata<'_>,
    steps: &[PlannedStep],
    bound: &[Bound],
) -> Vec<Bind> {
    let held = |step: &PlannedStep, member: MemberPosition| {
        entity
            .key_members()
            .position(|key_member| key_member == member)
            .map(|index| &step.key().values()[index])
            .or_else(|| {
                step.shape()
                    .stated
                    .rank(member)
                    .map(|index| &step.values()[index])
            })
            .cloned()
            .unwrap_or(Value::Null)
    };
    let gate = |step: &PlannedStep| {
        step.gate()
            .and_then(|(version, start)| start.value(entity.member(version).neutral_type()))
            .unwrap_or(Value::Null)
    };
    let first = || steps.first().unwrap_or_else(|| unreachable!());
    bound
        .iter()
        .map(|bound| match *bound {
            Bound::Member(member) => Bind::Scalar(held(first(), member)),
            Bound::Each(member) => Bind::Array(
                entity.member(member).neutral_type(),
                steps.iter().map(|step| held(step, member)).collect(),
            ),
            Bound::Gate => Bind::Scalar(gate(first())),
            Bound::EachGate => Bind::Array(
                first()
                    .gate()
                    .map_or_else(|| unreachable!(), |(version, _)| entity.member(version))
                    .neutral_type(),
                steps.iter().map(gate).collect(),
            ),
        })
        .collect()
}
