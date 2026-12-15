//! Temporal writes: the Valid-Time window a write states, judged against
//! its entity's temporality, what composed writes do to an object's
//! coverage, and the expansion of that transform over the milestones it
//! reaches into steps.

mod expansion;
mod merging;
mod transform;

use crate::error::{Error, ErrorKind};
use crate::model::{EntityMetadata, Temporality};
use crate::temporal_read::{TemporalBound, TemporalInterval};
use crate::value_types::Timestamp;

pub(crate) use expansion::{
    ExpansionRole, PendingOpening, Predecessor, PredecessorState, TEMPORAL_CONFLICT, TemporalWrite,
    expand, opening,
};
pub(crate) use transform::{CoverageTransform, SegmentEffect};

/// A new lineage an insertion of a temporal entity opens, before the
/// attempt's Transaction Instant is known: the Valid-Time window its author
/// stated, on a bitemporal entity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct NewLineage {
    valid: Option<TemporalInterval>,
}

impl NewLineage {
    /// The Valid-Time window the lineage opens over; none on a
    /// Transaction-Time entity.
    pub(crate) fn valid(self) -> Option<TemporalInterval> {
        self.valid
    }

    /// The Valid-Time start every write the insertion authorizes starts at:
    /// its anchor, on a bitemporal entity.
    pub(crate) fn anchor(self) -> Option<Timestamp> {
        self.valid.map(|valid| valid.start())
    }
}

/// The lineage an insertion of `entity` opens over the Valid-Time window
/// `[valid_from, until)` its author stated, open where `until` is absent;
/// none for an entity with no As-Of Axis.
///
/// # Errors
///
/// As [`window`] judges the window of an insert.
pub(crate) fn lineage(
    entity: EntityMetadata<'_>,
    valid_from: Option<Timestamp>,
    until: Option<Timestamp>,
) -> Result<Option<NewLineage>, Error> {
    let valid = window(entity, "insert", valid_from, until)?;
    Ok((entity.temporality() != Temporality::Nontemporal).then_some(NewLineage { valid }))
}

/// The Valid-Time window `[valid_from, until)` a `verb` of `entity` states,
/// open where `until` is absent; none for an entity without Valid Time.
///
/// # Errors
///
/// `write-instruction-invalid` of kind [`ErrorKind::Usage`], judged in this
/// order: an `until` on an entity without Valid Time, an `until` without
/// `valid_from`, a bitemporal write without `valid_from`, a `valid_from` on
/// an entity without Valid Time, and a window whose `until` is not after
/// its `valid_from`.
pub(crate) fn window(
    entity: EntityMetadata<'_>,
    verb: &str,
    valid_from: Option<Timestamp>,
    until: Option<Timestamp>,
) -> Result<Option<TemporalInterval>, Error> {
    let temporality = entity.temporality();
    let bitemporal = temporality == Temporality::Bitemporal;
    let root = entity.family_root().identity();
    let refused = |why: String| Error::new(ErrorKind::Usage, "write-instruction-invalid", why);
    let profile = || match temporality {
        Temporality::Nontemporal => "a non-temporal",
        _ => "a Transaction-Time",
    };
    match (valid_from, until) {
        (_, Some(_)) if !bitemporal => Err(refused(format!(
            "{root}: {} {verb} takes no until, since it declares no Valid Time to bound",
            profile()
        ))),
        (None, Some(_)) => Err(refused(format!(
            "{root}: a bounded {verb} states its window as a pair, and valid_from is absent"
        ))),
        (None, None) if bitemporal => Err(refused(format!(
            "{root}: a bitemporal {verb} requires valid_from, its own Valid-Time start"
        ))),
        (Some(_), None) if !bitemporal => Err(refused(format!(
            "{root}: {} {verb} takes no valid_from, since it declares no Valid Time",
            profile()
        ))),
        (Some(start), Some(end)) if end <= start => Err(refused(format!(
            "{root}: {verb} requires valid_from < until, and states [{start}, {end})"
        ))),
        (Some(start), until) => Ok(Some(TemporalInterval::new(
            start,
            until.map_or(TemporalBound::Infinity, TemporalBound::At),
        ))),
        (None, None) => Ok(None),
    }
}
