//! Expansion: what a temporal write does to the milestones it reaches and
//! to the pending opening it edits, and the stamps of every milestone it
//! opens.

use crate::error::{Error, ErrorKind, TemporalConflict};
use crate::model::{EntityMetadata, FieldPosition, TemporalDimension};
use crate::object_key::ModelObjectKey;
use crate::planned_step::{
    Derivation, MilestoneStep, MilestoneTarget, ObjectStateKey, PlannedStep, SettledWrite,
    Shortfall, WriteEffects,
};
use crate::row::EntityRow;
use crate::temporal_read::{TemporalBound, TemporalInterval, TemporalIntervals, axis_fields};
use crate::value::Timestamp;

use super::NewLineage;
use super::merging::{Produced, runs};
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
/// Transaction-Time start field its closes gate on where its strategy
/// gates, and the attempt's Transaction Instant, read only where the write
/// closes or opens a milestone.
pub(crate) struct TemporalWrite<'w> {
    pub(crate) key: &'w ModelObjectKey,
    pub(crate) transform: &'w CoverageTransform,
    pub(crate) gate: Option<FieldPosition>,
    pub(crate) instant: &'w dyn Fn() -> Timestamp,
}

/// A stored milestone a temporal write reaches: what the write holds of
/// it, why the write reaches it, and whether the attempt's record of the
/// rows it opened holds it at its address and intervals.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Predecessor<'r> {
    pub(crate) state: PredecessorState<'r>,
    pub(crate) role: ExpansionRole,
    pub(crate) owned: bool,
}

/// What a write holds of a predecessor.
#[derive(Debug, Clone, Copy)]
pub(crate) enum PredecessorState<'r> {
    /// Its complete stored row.
    Row(&'r EntityRow),
    /// The current milestone of a Transaction-Time-only object a readless
    /// stated target names by the start its caller states, and no row: a
    /// termination needs no cell of it but its key and that start.
    StatedStart(TemporalIntervals),
}

impl<'r> PredecessorState<'r> {
    fn intervals(self) -> TemporalIntervals {
        match self {
            Self::Row(row) => milestone(row),
            Self::StatedStart(intervals) => intervals,
        }
    }

    /// The stored row, which a readless stated target holds none of.
    fn stored(self) -> Option<&'r EntityRow> {
        match self {
            Self::Row(row) => Some(row),
            Self::StatedStart(_) => None,
        }
    }

    /// The stored row a successor carries the cells of: a readless stated
    /// target only terminates, producing no successor.
    fn row(self) -> &'r EntityRow {
        let stored = self.stored();
        stored.unwrap_or_else(|| unreachable!("a readless target has no successor"))
    }
}

/// Why a write reaches a predecessor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExpansionRole {
    /// The milestone a stated target's condition names, which the write
    /// transforms first, its gate the caller's precondition.
    Starting,
    /// The write's transform applies to it.
    Coverage,
    /// An earlier observation of coverage a later one describes, which the
    /// write only validates and retires.
    Validation,
}

/// The still-pending insertion a write edits: the row it opens and the
/// lineage it opens it over.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PendingOpening<'r> {
    pub(crate) row: &'r EntityRow,
    pub(crate) lineage: NewLineage,
}

/// What becomes of one reached predecessor.
#[derive(Debug)]
enum Disposal {
    /// Closed at the attempt's instant.
    Close,
    /// Kept as it stands, proven by a guard.
    Guard,
    /// The attempt's own row, removed.
    Remove,
    /// The attempt's own row, its address kept for this row, which it is
    /// revised in place into where they differ.
    Keep(EntityRow),
}

/// A predecessor the write settles a statement or a piece for.
struct Reached<'r> {
    state: PredecessorState<'r>,
    role: ExpansionRole,
    starting: TemporalIntervals,
    disposal: Disposal,
}

/// A row the write leaves current, opened or revised in place, with each
/// reached predecessor's part of it: the whole row on a
/// Transaction-Time-only object.
struct Left {
    row: EntityRow,
    parts: Vec<(usize, Option<TemporalInterval>)>,
    /// Whether an owned predecessor keeps its address for the row, as it
    /// stands or revised in place, rather than the row opened.
    kept: bool,
    /// Whether the row opens only gaps a replacement fills.
    gap: bool,
}

/// The steps and effects of `write` over the pending opening it edits, if
/// any, over `predecessors`, the milestones its conditions start from
/// first in the order given, then validated observations, and over the
/// `gaps` a replacement opens where no coverage stands.
///
/// A predecessor the transform does not reach is left alone. One it leaves
/// as it was is kept, needing no statement where the attempt opened it or
/// holds its shared lock, and a guard otherwise. Any other is closed where
/// the attempt did not open it, and otherwise revised in place into its
/// piece that keeps its address, or removed where none does. The rows the
/// write produces then merge where they continue one another (`merging`):
/// an owned predecessor whose own piece ends a merged run is revised into
/// all of it, and every other owned predecessor a run absorbed is removed.
/// Steps run every close, guard and removal, then every revision, then
/// every opening in Valid-Time order, a run of gaps alone after the rest.
///
/// # Errors
///
/// `temporal-conflict` of kind [`ErrorKind::Conflict`], transient, where the
/// attempt's Transaction Instant does not follow the stored Transaction-Time
/// start of a milestone the write would close.
pub(crate) fn expand(
    entity: EntityMetadata<'_>,
    write: &TemporalWrite<'_>,
    opening: Option<PendingOpening<'_>>,
    predecessors: &[Predecessor<'_>],
    gaps: &[(TemporalInterval, &EntityRow)],
) -> Result<SettledWrite, Error> {
    let mut produced = opening
        .into_iter()
        .flat_map(|opening| {
            write
                .transform
                .successors(opening.lineage.valid)
                .into_iter()
                .map(move |successor| (opening, successor))
        })
        .map(|(opening, successor)| Produced {
            row: piece(opening.row, successor, write.instant),
            reached: None,
            keeps: false,
            gap: false,
        })
        .collect::<Vec<_>>();
    let ordered = [
        ExpansionRole::Starting,
        ExpansionRole::Validation,
        ExpansionRole::Coverage,
    ]
    .into_iter()
    .flat_map(|role| {
        predecessors
            .iter()
            .filter(move |predecessor| predecessor.role == role)
    });
    let mut reached = Vec::new();
    for predecessor in ordered {
        let starting = predecessor.state.intervals();
        let Some((disposal, pieces)) = disposition(write, predecessor, starting) else {
            continue;
        };
        let index = reached.len();
        let kept = pieces.kept;
        produced.extend(
            pieces
                .successors
                .into_iter()
                .enumerate()
                .map(|(place, successor)| Produced {
                    row: piece(predecessor.state.row(), successor, write.instant),
                    reached: Some(index),
                    keeps: kept == Some(place),
                    gap: false,
                }),
        );
        reached.push(Reached {
            state: predecessor.state,
            role: predecessor.role,
            starting,
            disposal,
        });
    }
    let keyed: EntityRow = entity
        .key_fields()
        .zip(write.key.values())
        .map(|(field, value)| (field, value.clone()))
        .collect();
    produced.extend(gaps.iter().map(|&(gap, state)| Produced {
        row: piece(
            &keyed,
            Successor {
                coverage: Some(gap),
                assigned: Some(state),
            },
            write.instant,
        ),
        reached: None,
        keeps: false,
        gap: true,
    }));
    let left = realized(entity, produced, &mut reached);
    settled(entity, write, &reached, &left)
}

/// The pieces a predecessor's disposition produces, and which of them keeps
/// the owned predecessor's address.
#[derive(Default)]
struct Pieces<'t> {
    successors: Vec<Successor<'t>>,
    kept: Option<usize>,
}

/// What `write` does to `predecessor`, stored at `starting`, and the
/// pieces it produces; none where the write leaves it alone with no
/// statement. A validated predecessor produces none.
fn disposition<'t>(
    write: &TemporalWrite<'t>,
    predecessor: &Predecessor<'_>,
    starting: TemporalIntervals,
) -> Option<(Disposal, Pieces<'t>)> {
    let coverage = starting.valid_interval();
    let successors = match predecessor.role {
        ExpansionRole::Validation => Vec::new(),
        ExpansionRole::Starting | ExpansionRole::Coverage => {
            if !write.transform.reaches(coverage) {
                return None;
            }
            let successors = write.transform.successors(coverage);
            let stored = predecessor.state.stored();
            if stored.is_some_and(|row| unchanged(row, coverage, &successors)) {
                let guarded = !predecessor.owned && write.gate.is_some();
                return guarded.then(|| (Disposal::Guard, Pieces::default()));
            }
            successors
        }
    };
    let end = coverage.map(|coverage| coverage.end());
    let kept = successors
        .iter()
        .position(|successor| successor.coverage.map(|coverage| coverage.end()) == end)
        .filter(|_| predecessor.owned);
    let disposal = if predecessor.owned {
        Disposal::Remove
    } else {
        Disposal::Close
    };
    Some((disposal, Pieces { successors, kept }))
}

/// Whether `successors` leave the milestone stored as `row` over
/// `coverage` as it was: together they cover all of it, each meeting the
/// next, and each field one assigns already holds its value there, a
/// value object by its declared fields alone.
fn unchanged(
    row: &EntityRow,
    coverage: Option<TemporalInterval>,
    successors: &[Successor<'_>],
) -> bool {
    let extent = |successor: &Successor<'_>| successor.coverage.unwrap_or_else(|| unreachable!());
    let whole = match (coverage, successors.first(), successors.last()) {
        (None, Some(_), _) => successors.len() == 1,
        (Some(coverage), Some(first), Some(last)) => {
            extent(first).start() == coverage.start()
                && extent(last).end() == coverage.end()
                && successors
                    .windows(2)
                    .all(|pair| extent(&pair[0]).meets(extent(&pair[1])))
        }
        _ => false,
    };
    whole
        && successors.iter().all(|successor| {
            successor.assigned.is_none_or(|assigned| {
                assigned.present().all(|(field, value)| {
                    row.get(field)
                        .is_some_and(|stored| stored.eq_ignoring_undeclared(value))
                })
            })
        })
}

/// The intervals of the stored milestone `row`.
fn milestone(row: &EntityRow) -> TemporalIntervals {
    *row.intervals().unwrap_or_else(|| unreachable!())
}

/// The row `successor` opens of the state stored as `of`: that state with
/// the successor's assignments overlaid, current in Transaction Time from
/// the attempt's instant over the successor's Valid Time.
fn piece(of: &EntityRow, successor: Successor<'_>, instant: &dyn Fn() -> Timestamp) -> EntityRow {
    let mut row = of.clone();
    successor
        .assigned
        .into_iter()
        .for_each(|assigned| row.overlay(assigned));
    stamped(row, successor.coverage, instant())
}

/// The rows `produced` leave current once merged, each kept at the address
/// of the owned predecessor whose own piece ends it, which ends where that
/// predecessor ends, or opened. An owned predecessor stays removed unless
/// its own piece ends a run.
fn realized(
    entity: EntityMetadata<'_>,
    produced: Vec<Produced>,
    reached: &mut [Reached<'_>],
) -> Vec<Left> {
    runs(entity, produced)
        .into_iter()
        .map(|run| {
            let parts = run
                .iter()
                .filter_map(|field| field.reached.map(|index| (index, field.valid())))
                .collect();
            let start = run[0].valid().map(|valid| valid.start());
            let gap = run.iter().all(|field| field.gap);
            let edge = run.into_iter().last().unwrap_or_else(|| unreachable!());
            let row = merged(edge.row, start);
            let kept = edge.reached.filter(|_| edge.keeps);
            if let Some(own) = kept {
                reached[own].disposal = Disposal::Keep(row.clone());
            }
            Left {
                row,
                parts,
                kept: kept.is_some(),
                gap,
            }
        })
        .collect()
}

/// `row`, the last row of a run, over the run's Valid Time from `start`.
fn merged(row: EntityRow, start: Option<Timestamp>) -> EntityRow {
    let Some((start, intervals)) = start.zip(row.intervals().copied()) else {
        return row;
    };
    let valid = intervals
        .valid_interval()
        .map(|valid| TemporalInterval::new(start, valid.end()));
    row.with_intervals(Some(TemporalIntervals::new(intervals.tx_interval(), valid)))
}

/// What revising the attempt's own row stored as `own` in place into
/// `into` assigns: each field whose value differs, and the Valid-Time
/// start where it moves; none where nothing does.
fn revision(own: &EntityRow, into: &EntityRow) -> Option<(EntityRow, Option<TemporalIntervals>)> {
    let assigned: EntityRow = into
        .present()
        .filter(|&(field, value)| own.get(field) != Some(value))
        .map(|(field, value)| (field, value.clone()))
        .collect();
    let valid_start = |row: &EntityRow| {
        row.intervals()
            .and_then(TemporalIntervals::valid_interval)
            .map(|valid| valid.start())
    };
    let moved = (valid_start(own) != valid_start(into))
        .then(|| *into.intervals().unwrap_or_else(|| unreachable!()));
    (assigned.present().next().is_some() || moved.is_some()).then_some((assigned, moved))
}

/// The steps and effects of the write once each reached predecessor's
/// disposal and the rows it leaves are settled.
fn settled(
    entity: EntityMetadata<'_>,
    write: &TemporalWrite<'_>,
    reached: &[Reached<'_>],
    left: &[Left],
) -> Result<SettledWrite, Error> {
    let axis = |dimension| axis_fields(entity).find(|axis| axis.dimension == dimension);
    let transaction = TemporalDimension::TransactionTime;
    let tx_end = axis(transaction).unwrap_or_else(|| unreachable!()).end;
    let valid_start = axis(TemporalDimension::ValidTime).map(|axis| axis.start);
    let step = |own: &Reached<'_>| MilestoneStep {
        key: write.key.clone(),
        starting: own.starting,
        gate: write.gate,
        on_shortfall: match (write.gate, own.role) {
            (Some(_), ExpansionRole::Starting) => Shortfall::FailedPrecondition,
            (Some(_), _) => Shortfall::OptimisticLockConflict,
            (None, _) => Shortfall::StaleWrite,
        },
    };
    let mut effects = Vec::new();
    let mut revisions = Vec::new();
    let mut removed = Vec::new();
    for own in reached {
        match &own.disposal {
            Disposal::Close => {
                let instant = (write.instant)();
                let stored = own.starting.tx_interval().start();
                if instant <= stored {
                    return Err(conflict(entity, write.key, instant, stored));
                }
                effects.push(PlannedStep::close(step(own), tx_end, instant));
            }
            Disposal::Guard => effects.push(PlannedStep::guard(step(own))),
            Disposal::Remove => {
                effects.push(PlannedStep::removal(step(own)));
                removed.push(MilestoneTarget::of(write.key.clone(), &own.starting));
            }
            Disposal::Keep(into) => {
                revisions.extend(revision(own.state.row(), into).map(|(assigned, moved)| {
                    let start = || valid_start.unwrap_or_else(|| unreachable!());
                    let moved = moved.map(|intervals| (start(), intervals));
                    PlannedStep::revision(step(own), assigned, moved)
                }));
            }
        }
    }
    let opened = left
        .iter()
        .map(|left| {
            let intervals = left.row.intervals().unwrap_or_else(|| unreachable!());
            (
                MilestoneTarget::of(write.key.clone(), intervals),
                *intervals,
            )
        })
        .collect();
    let openings = left
        .iter()
        .filter(|left| !left.kept && !left.gap)
        .chain(left.iter().filter(|left| left.gap))
        .map(|left| PlannedStep::insert(write.key.clone(), left.row.clone()));
    let derived = reached
        .iter()
        .enumerate()
        .filter(|(_, own)| !matches!(own.disposal, Disposal::Guard))
        .map(|(index, own)| {
            let rows = left
                .iter()
                .flat_map(|left| {
                    left.parts
                        .iter()
                        .filter(move |(part, _)| *part == index)
                        .map(move |(_, share)| (left.row.clone(), *share))
                })
                .collect();
            Derivation::new(
                ObjectStateKey::milestone(write.key.clone(), &own.starting),
                rows,
            )
        })
        .collect();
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

fn conflict(
    entity: EntityMetadata<'_>,
    key: &ModelObjectKey,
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
