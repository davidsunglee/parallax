//! Write payloads: the value each placeholder of a write statement binds,
//! taken from the keys and stated values of the objects the write states
//! and the version its gate compares.

use crate::model::{EntityMetadata, MemberPosition};
use crate::planned_step::Bound;
use crate::planned_step::PlannedStep;
use crate::port::Bind;
use crate::value::{ObjectKey, Value};

/// The bind of each of `bound` for `step`: the value its objects hold for a
/// member, the array of the values each holds for one, or the version its
/// gate compares, in the version member's width. A key member's value is
/// its object's key's, and any other member's is the one its write states.
pub(crate) fn binds(entity: EntityMetadata<'_>, step: &PlannedStep, bound: &[Bound]) -> Vec<Bind> {
    let stated = &step.shape().stated;
    let held = |(key, values): (&ObjectKey, &[Value]), member: MemberPosition| {
        entity
            .key_members()
            .position(|key_member| key_member == member)
            .map(|index| &key.values()[index])
            .or_else(|| stated.rank(member).map(|index| &values[index]))
            .cloned()
            .unwrap_or(Value::Null)
    };
    bound
        .iter()
        .map(|bound| match *bound {
            Bound::Member(member) => Bind::Scalar(held(
                step.objects().next().unwrap_or_else(|| unreachable!()),
                member,
            )),
            Bound::Each(member) => Bind::Array(
                entity.member(member).neutral_type(),
                step.objects().map(|object| held(object, member)).collect(),
            ),
            Bound::Gate => Bind::Scalar(
                step.gate()
                    .and_then(|(version, start)| start.value(entity.member(version).neutral_type()))
                    .unwrap_or(Value::Null),
            ),
        })
        .collect()
}
