//! Write payloads: the value each placeholder of a write statement binds,
//! taken from the row the write states.

use crate::model::MemberPosition;
use crate::port::Bind;
use crate::value::{EntityRow, Value};

/// The bind of each of `members`, the value `row` holds for it.
pub(crate) fn binds(row: &EntityRow, members: &[MemberPosition]) -> Vec<Bind> {
    members
        .iter()
        .map(|member| Bind::Scalar(row.get(*member).cloned().unwrap_or(Value::Null)))
        .collect()
}
