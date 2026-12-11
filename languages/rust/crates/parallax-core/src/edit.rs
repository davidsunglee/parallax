//! Edits: a write of an edited object states exactly the members assigned
//! along its derivation, and leaves every other member as stored.

use crate::value::{MemberMask, Value};

/// The members a write states once the edit `over` follows the write
/// `under`, each with its value: every member either states, holding
/// `over`'s value where both do. Each side's values are one for each member
/// its mask holds, in member order, and so are the result's.
pub(crate) fn overlaid(
    (under, under_values): (&MemberMask, &[Value]),
    (over, over_values): (&MemberMask, &[Value]),
) -> (MemberMask, Box<[Value]>) {
    let stated = under.union(over);
    let values = stated
        .members()
        .map(|member| {
            let (values, index) = over.rank(member).map_or_else(
                || (under_values, under.rank(member)),
                |index| (over_values, Some(index)),
            );
            values[index.unwrap_or_else(|| unreachable!())].clone()
        })
        .collect();
    (stated, values)
}
