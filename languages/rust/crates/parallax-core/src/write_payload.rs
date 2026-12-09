//! Write payloads: the value each placeholder of a write statement binds,
//! taken from the rows the write states and the version its gate compares.

use crate::model::EntityMetadata;
use crate::planned_step::Bound;
use crate::planned_step::PlannedStep;
use crate::port::Bind;
use crate::value::{EntityRow, Value};

/// The bind of each of `bound` for `step`: the value its rows hold for a
/// member, the array of the values each holds for one, or the version its
/// gate compares, in the version member's width.
pub(crate) fn binds(entity: EntityMetadata<'_>, step: &PlannedStep, bound: &[Bound]) -> Vec<Bind> {
    let held = |row: &EntityRow, member| row.get(member).cloned().unwrap_or(Value::Null);
    bound
        .iter()
        .map(|bound| match *bound {
            Bound::Member(member) => Bind::Scalar(held(step.row(), member)),
            Bound::Each(member) => Bind::Array(
                entity.member(member).neutral_type(),
                step.rows().map(|row| held(row, member)).collect(),
            ),
            Bound::Gate => Bind::Scalar(
                step.gate(entity)
                    .and_then(|(version, observed)| {
                        observed.value(entity.member(version).neutral_type())
                    })
                    .unwrap_or(Value::Null),
            ),
        })
        .collect()
}
