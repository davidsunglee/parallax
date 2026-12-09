//! Write payloads: the value each placeholder of a write statement binds,
//! taken from the row the write states and the version its gate compares.

use crate::model::EntityMetadata;
use crate::planned_step::PlannedStep;
use crate::port::Bind;
use crate::sql::Bound;
use crate::value::Value;

/// The bind of each of `bound` for `step`: the value its row holds for a
/// member, or the version its gate compares, in the version member's width.
pub(crate) fn binds(entity: EntityMetadata<'_>, step: &PlannedStep, bound: &[Bound]) -> Vec<Bind> {
    bound
        .iter()
        .map(|bound| {
            let value = match *bound {
                Bound::Member(member) => step.row().get(member).cloned(),
                Bound::Gate => step.gate(entity).and_then(|(version, observed)| {
                    observed.value(entity.member(version).neutral_type())
                }),
            };
            Bind::Scalar(value.unwrap_or(Value::Null))
        })
        .collect()
}
