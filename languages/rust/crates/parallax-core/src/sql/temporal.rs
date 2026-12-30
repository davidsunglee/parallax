//! Temporal terms: the visibility condition a read's Temporal Selections
//! put on each row alias that reads a temporal table, and the comparisons
//! of an axis's endpoints they are written from.

use super::text::{AliasedRow, SelectBuilder};
use super::{Placeholder, ReadInput, WindowBound};
use crate::model::TemporalDimension;
use crate::object_query::{TemporalSelection, TemporalSelections};

/// The terms `selections` put on `row`, Valid Time before Transaction Time,
/// each placeholder pushed onto `builder`'s stream as it is written: none for
/// a dimension the row's entity does not declare, or that a selection
/// leaves unconditioned.
pub(super) fn temporal_terms<'t>(
    builder: &SelectBuilder<'t>,
    row: AliasedRow<'t>,
    selections: TemporalSelections<()>,
) -> Vec<String> {
    row.entity
        .as_of_axes()
        .filter_map(|axis| {
            let dimension = axis.dimension();
            let column = |name: &str| {
                let field = row.entity.field_named(name);
                field.map(|field| builder.column(row, field))
            };
            let start = column(axis.start().name())?;
            let end = column(axis.end().name())?;
            match selections.get(dimension)? {
                TemporalSelection::Latest => {
                    Some(open(&end, |placeholder| builder.placeholder(placeholder)))
                }
                TemporalSelection::AsOf(()) => Some(containing(builder, (&start, &end), dimension)),
                TemporalSelection::Range((), ()) => {
                    Some(overlapping(builder, (&start, &end), dimension))
                }
                TemporalSelection::History => None,
            }
        })
        .collect()
}

/// The term of a row whose interval is still open: its end column `end`
/// equal to the open end, whose placeholder `placed` writes.
pub(super) fn open<Input>(
    end: &str,
    placed: impl FnOnce(Placeholder<Input>) -> &'static str,
) -> String {
    format!("{end} = {}", placed(Placeholder::OpenEnd))
}

/// The term of a row whose half-open interval on `dimension` holds the
/// selection's instant: its start at or before it, its end after it.
fn containing(
    builder: &SelectBuilder<'_>,
    (start, end): (&str, &str),
    dimension: TemporalDimension,
) -> String {
    let instant = || builder.placeholder(Placeholder::Scalar(ReadInput::Coordinate(dimension)));
    format!("{start} <= {} and {end} > {}", instant(), instant())
}

/// The term of a row whose half-open interval on `dimension` overlaps the
/// range selection's window: its start before the window's end, its end
/// after the window's start, binding the window's end first.
fn overlapping(
    builder: &SelectBuilder<'_>,
    (start, end): (&str, &str),
    dimension: TemporalDimension,
) -> String {
    let bound =
        |bound| builder.placeholder(Placeholder::Scalar(ReadInput::Window(dimension, bound)));
    format!(
        "{start} < {} and {end} > {}",
        bound(WindowBound::End),
        bound(WindowBound::Start)
    )
}

#[cfg(test)]
mod tests;
