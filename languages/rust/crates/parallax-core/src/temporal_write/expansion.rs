//! Expansion: what a temporal write does to the milestones it reaches, and
//! the stamps of every milestone it opens.

use crate::error::{Error, ErrorKind, TemporalConflict};
use crate::model::{EntityMetadata, MemberPosition, TemporalDimension};
use crate::planned_step::{
    Derivation, MilestoneStep, MilestoneTarget, ObjectStateKey, PlannedStep, SettledWrite,
    Shortfall, WriteEffects,
};
use crate::temporal_read::{TemporalBound, TemporalInterval, TemporalIntervals, axis_members};
use crate::value::{EntityRow, ObjectKey};
use crate::value_types::Timestamp;

use super::NewLineage;
use super::transform::{CoverageTransform, Successor};

/// The code of a close the attempt's Transaction Instant cannot follow.
pub(crate) const TEMPORAL_CONFLICT: &str = "temporal-conflict";

/// `row` as the milestone `lineage` opens at the Transaction Instant
/// `instant`: current in Transaction Time from that instant, over the
/// lineage's Valid-Time window where it has one.
pub(crate) fn opening(row: EntityRow, lineage: NewLineage, instant: Timestamp) -> EntityRow {
    stamped(row, lineage.valid, instant)
}

/// `row` current in Transaction Time from `instant`, over `valid` where the
/// object has Valid Time.
fn stamped(row: EntityRow, valid: Option<TemporalInterval>, instant: Timestamp) -> EntityRow {
    let tx = TemporalInterval::new(instant, TemporalBound::Infinity);
    row.with_intervals(Some(TemporalIntervals::new(tx, valid)))
}

/// One object's composed temporal write, settled before any predecessor is
/// in hand: the object, what its writes do to its coverage, the
/// Transaction-Time start member its closes gate on where its strategy
/// gates, and the attempt's Transaction Instant, read only where the write
/// closes or opens a milestone.
pub(crate) struct TemporalWrite<'w> {
    pub(crate) key: &'w ObjectKey,
    pub(crate) transform: &'w CoverageTransform,
    pub(crate) gate: Option<MemberPosition>,
    pub(crate) instant: &'w dyn Fn() -> Timestamp,
}

/// A stored milestone a temporal write reaches: its complete row, why the
/// write reaches it, and whether the attempt's record of the rows it opened
/// holds it at its address and intervals.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Predecessor<'r> {
    pub(crate) row: &'r EntityRow,
    pub(crate) role: ExpansionRole,
    pub(crate) owned: bool,
}

/// Why a write reaches a predecessor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExpansionRole {
    /// The write's transform applies to it.
    Coverage,
    /// An earlier observation of coverage a later one describes, which the
    /// write only validates and retires.
    Validation,
}

/// What one predecessor comes to.
enum Disposition<'t> {
    /// Kept as it stands, with no statement.
    Kept,
    /// Kept as it stands, proven by a guard.
    Guarded,
    /// The attempt's own row, revised in place by the members its one
    /// successor assigns.
    Revised(&'t EntityRow),
    /// The attempt's own row, removed with no successor.
    Removed,
    /// Closed, its successors opened.
    Closed(Vec<Successor<'t>>),
}

/// The steps and effects of `write` over `predecessors`, validated
/// observations first: every close, guard and removal, then every
/// revision, then every opening. A predecessor the write leaves as it was is
/// kept, needing no statement where the attempt opened it or holds its
/// shared lock, and a guard otherwise. Of the others, the attempt's own row
/// is revised in place or removed, and any other closed, its successors
/// opened.
///
/// # Errors
///
/// `temporal-conflict` of kind [`ErrorKind::Conflict`], transient, where the
/// attempt's Transaction Instant does not follow the stored Transaction-Time
/// start of a milestone the write would close.
pub(crate) fn expand(
    entity: EntityMetadata<'_>,
    write: &TemporalWrite<'_>,
    predecessors: &[Predecessor<'_>],
) -> Result<SettledWrite, Error> {
    let transaction =
        axis_members(entity).find(|axis| axis.dimension == TemporalDimension::TransactionTime);
    let tx_end = transaction.unwrap_or_else(|| unreachable!()).end;
    let on_shortfall = if write.gate.is_some() {
        Shortfall::OptimisticLockConflict
    } else {
        Shortfall::StaleWrite
    };
    let ordered = predecessors
        .iter()
        .filter(|predecessor| predecessor.role == ExpansionRole::Validation)
        .chain(
            predecessors
                .iter()
                .filter(|predecessor| predecessor.role == ExpansionRole::Coverage),
        );
    let mut effects = Vec::new();
    let mut revisions = Vec::new();
    let mut openings = Vec::new();
    let mut opened = Vec::new();
    let mut removed = Vec::new();
    let mut derived = Vec::new();
    for predecessor in ordered {
        let intervals = predecessor.row.intervals();
        let starting = *intervals.unwrap_or_else(|| unreachable!());
        let target = MilestoneTarget::of(write.key.clone(), &starting);
        let state = ObjectStateKey::milestone(write.key.clone(), &starting);
        let step = MilestoneStep {
            key: write.key.clone(),
            starting,
            gate: write.gate,
            on_shortfall,
        };
        match disposition(write, predecessor) {
            Disposition::Kept => {}
            Disposition::Guarded => effects.push(PlannedStep::guard(step)),
            Disposition::Revised(assigned) => {
                let mut revised = predecessor.row.clone();
                revised.overlay(assigned);
                revisions.push(PlannedStep::revision(
                    step,
                    changed(predecessor.row, assigned),
                ));
                derived.push(Derivation::new(state, vec![revised]));
            }
            Disposition::Removed => {
                effects.push(PlannedStep::removal(step));
                removed.push(target);
                derived.push(Derivation::new(state, Vec::new()));
            }
            Disposition::Closed(successors) => {
                let instant = (write.instant)();
                let stored = starting.tx_interval().start();
                if instant <= stored {
                    return Err(conflict(entity, write.key, instant, stored));
                }
                effects.push(PlannedStep::close(step, tx_end, instant));
                let rows: Vec<EntityRow> = successors
                    .into_iter()
                    .map(|successor| successor_row(predecessor.row, successor, instant))
                    .collect();
                for row in &rows {
                    let intervals = *row.intervals().unwrap_or_else(|| unreachable!());
                    opened.push((
                        MilestoneTarget::of(write.key.clone(), &intervals),
                        intervals,
                    ));
                    openings.push(PlannedStep::insert(write.key.clone(), row.clone()));
                }
                derived.push(Derivation::new(state, rows));
            }
        }
    }
    let steps = effects
        .into_iter()
        .chain(revisions)
        .chain(openings)
        .collect();
    Ok(SettledWrite::new(
        steps,
        WriteEffects::temporal(opened, removed, derived),
    ))
}

/// The members of `assigned` whose values differ from the ones the
/// milestone stored as `row` holds: what a revision of it assigns.
fn changed(row: &EntityRow, assigned: &EntityRow) -> EntityRow {
    assigned
        .present()
        .filter(|&(member, value)| row.get(member) != Some(value))
        .map(|(member, value)| (member, value.clone()))
        .collect()
}

/// What `write` does to `predecessor`.
fn disposition<'t>(write: &TemporalWrite<'t>, predecessor: &Predecessor<'_>) -> Disposition<'t> {
    let successors = match predecessor.role {
        ExpansionRole::Coverage => write.transform.successors(),
        ExpansionRole::Validation => Vec::new(),
    };
    let unchanged =
        predecessor.role == ExpansionRole::Coverage && unchanged(predecessor.row, &successors);
    match (unchanged, predecessor.owned) {
        (true, owned) if owned || write.gate.is_none() => Disposition::Kept,
        (true, _) => Disposition::Guarded,
        (false, true) => match successors.as_slice() {
            [
                Successor {
                    assigned: Some(assigned),
                },
            ] => Disposition::Revised(assigned),
            _ => Disposition::Removed,
        },
        (false, false) => Disposition::Closed(successors),
    }
}

/// Whether `successors` leave the milestone stored as `row` as it was:
/// one successor covering all of it, each member it assigns already holding
/// its value there.
fn unchanged(row: &EntityRow, successors: &[Successor<'_>]) -> bool {
    match successors {
        [successor] => successor.assigned.is_none_or(|assigned| {
            assigned
                .present()
                .all(|(member, value)| row.get(member) == Some(value))
        }),
        _ => false,
    }
}

/// The row `successor` opens of the milestone stored as `predecessor`: its
/// state with the successor's assignments overlaid, current in Transaction
/// Time from `instant` over the predecessor's Valid Time.
fn successor_row(
    predecessor: &EntityRow,
    successor: Successor<'_>,
    instant: Timestamp,
) -> EntityRow {
    let valid = predecessor
        .intervals()
        .and_then(TemporalIntervals::valid_interval);
    let mut row = predecessor.clone();
    successor
        .assigned
        .into_iter()
        .for_each(|assigned| row.overlay(assigned));
    stamped(row, valid, instant)
}

fn conflict(
    entity: EntityMetadata<'_>,
    key: &ObjectKey,
    instant: Timestamp,
    stored: Timestamp,
) -> Error {
    Error::new(
        ErrorKind::Conflict,
        TEMPORAL_CONFLICT,
        format!(
            "the {} of key {key} would close at the attempt's instant {instant}, which does not \
             follow its stored Transaction-Time start {stored}",
            entity.identity()
        ),
    )
    .transient()
    .with_temporal_conflict(TemporalConflict::new(
        entity.identity().clone(),
        key.values().into(),
        instant,
        stored,
    ))
}
