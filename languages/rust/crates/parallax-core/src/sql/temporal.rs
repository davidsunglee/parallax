//! Temporal terms: the visibility condition a read's Temporal Selections
//! put on each row alias that reads a temporal table, and the comparisons
//! of an axis's endpoints they are written from.

use super::text::{Row, Text};
use super::{Placeholder, ReadInput};
use crate::model::TemporalDimension;
use crate::object_query::{TemporalSelection, TemporalSelections};

/// The terms `selections` put on `row`, Valid Time before Transaction Time,
/// each placeholder pushed onto `text`'s stream as it is written: none for
/// a dimension the row's entity does not declare, or that a selection
/// leaves unconditioned.
pub(super) fn temporal_terms<'t>(
    text: &Text<'t>,
    row: Row<'t>,
    selections: TemporalSelections<()>,
) -> Vec<String> {
    row.entity
        .as_of_axes()
        .filter_map(|axis| {
            let dimension = axis.dimension();
            let column = |name: &str| {
                let member = row.entity.member_named(name);
                member.map(|member| text.column(row, member))
            };
            let start = column(axis.start().name())?;
            let end = column(axis.end().name())?;
            match selections.get(dimension)? {
                TemporalSelection::Latest => Some(open(text, &end, dimension)),
                TemporalSelection::AsOf(()) => Some(containing(text, (&start, &end), dimension)),
                TemporalSelection::Range(..) | TemporalSelection::History => None,
            }
        })
        .collect()
}

/// The term of a row whose interval on `dimension` is still open: its end
/// equal to the open end.
fn open(text: &Text<'_>, end: &str, dimension: TemporalDimension) -> String {
    let bound = text.placeholder(Placeholder::TemporalBound(ReadInput::Coordinate(dimension)));
    format!("{end} = {bound}")
}

/// The term of a row whose half-open interval on `dimension` holds the
/// selection's instant: its start at or before it, its end after it.
fn containing(text: &Text<'_>, (start, end): (&str, &str), dimension: TemporalDimension) -> String {
    let instant = || text.placeholder(Placeholder::Scalar(ReadInput::Coordinate(dimension)));
    format!("{start} <= {} and {end} > {}", instant(), instant())
}

#[cfg(test)]
mod tests;
