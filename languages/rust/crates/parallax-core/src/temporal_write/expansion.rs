//! Expansion: what a temporal write does to the milestones it reaches.

use crate::temporal_read::{TemporalBound, TemporalInterval, TemporalIntervals};
use crate::value::EntityRow;
use crate::value_types::Timestamp;

use super::NewLineage;

/// `row` as the milestone `lineage` opens at the Transaction Instant
/// `instant`: current in Transaction Time from that instant, over the
/// lineage's Valid-Time window where it has one.
pub(crate) fn opening(row: EntityRow, lineage: NewLineage, instant: Timestamp) -> EntityRow {
    let tx = TemporalInterval::new(instant, TemporalBound::Infinity);
    row.with_intervals(Some(TemporalIntervals::new(tx, lineage.valid)))
}
