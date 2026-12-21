//! Planned steps: what finalized writes do to stored rows, what makes two
//! writes alike, the spans of steps one statement submits, the observed
//! states of the objects they address, and what each settled write's
//! success publishes.

use std::ops::Range;

use crate::model::{EntityId, FieldPosition};
use crate::object_key::ModelObjectKey;
use crate::row::{EntityRow, FieldSet};
use crate::temporal_read::{TemporalBound, TemporalEdge, TemporalInterval, TemporalIntervals};
use crate::value::Timestamp;
use crate::version::Version;

/// One observed state of an object: its key, and the version a read of a
/// versioned object observed or the milestone a read of a temporal one
/// observed, by its starts.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct ObjectStateKey {
    key: ModelObjectKey,
    state: ObservedState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum ObservedState {
    Version(Version),
    Milestone(TemporalEdge),
}

impl ObjectStateKey {
    pub(crate) fn versioned(key: ModelObjectKey, version: Version) -> Self {
        Self {
            key,
            state: ObservedState::Version(version),
        }
    }

    /// The state of the milestone of the object `key` whose intervals are
    /// `intervals`: every read selecting that milestone observes it.
    pub(crate) fn milestone(key: ModelObjectKey, intervals: &TemporalIntervals) -> Self {
        Self {
            key,
            state: ObservedState::Milestone(intervals.edge()),
        }
    }

    pub(crate) fn key(&self) -> &ModelObjectKey {
        &self.key
    }

    /// Whether the state is a milestone's starting at `start` in
    /// Transaction Time.
    pub(crate) fn starts_at(&self, start: Timestamp) -> bool {
        matches!(self.state, ObservedState::Milestone(edge) if edge.tx_start() == start)
    }
}

/// One milestone's address: its object's key and the end of each interval
/// it holds, without its starts or its fields.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct MilestoneTarget {
    key: ModelObjectKey,
    tx_end: TemporalBound,
    valid_end: Option<TemporalBound>,
}

impl MilestoneTarget {
    /// The address of the milestone of the object `key` whose intervals
    /// are `intervals`.
    pub(crate) fn of(key: ModelObjectKey, intervals: &TemporalIntervals) -> Self {
        Self {
            key,
            tx_end: intervals.tx_interval().end(),
            valid_end: intervals.valid_interval().map(|valid| valid.end()),
        }
    }
}

/// What a settled write left of one milestone it changed: the state it
/// found, and each current row the write left in its place, complete, with
/// the Valid Time of the part of it that state became: the whole row on a
/// Transaction-Time-only object, where none.
#[derive(Debug)]
pub(crate) struct Derivation {
    predecessor: ObjectStateKey,
    rows: Vec<(EntityRow, Option<TemporalInterval>)>,
}

impl Derivation {
    pub(crate) fn new(
        predecessor: ObjectStateKey,
        rows: Vec<(EntityRow, Option<TemporalInterval>)>,
    ) -> Self {
        Self { predecessor, rows }
    }

    pub(crate) fn predecessor(&self) -> &ObjectStateKey {
        &self.predecessor
    }

    pub(crate) fn rows(&self) -> &[(EntityRow, Option<TemporalInterval>)] {
        &self.rows
    }
}

/// What a settled write's success publishes to the attempt: the version
/// each versioned update left the state it started from at, the objects
/// keyed deletions removed, the milestones it opened with the intervals
/// each opened at, the rows of its own it removed, and what it left of each
/// predecessor it changed.
#[derive(Debug, Default)]
pub(crate) struct WriteEffects {
    advanced: Vec<(ObjectStateKey, Version)>,
    destroyed: Vec<ModelObjectKey>,
    opened: Vec<(MilestoneTarget, TemporalIntervals)>,
    removed: Vec<MilestoneTarget>,
    derived: Vec<Derivation>,
}

impl WriteEffects {
    /// An update that carried the state `from` to `to`.
    pub(crate) fn advanced(from: ObjectStateKey, to: Version) -> Self {
        Self {
            advanced: vec![(from, to)],
            ..Self::default()
        }
    }

    /// A keyed deletion of the object `key`.
    pub(crate) fn destroyed(key: ModelObjectKey) -> Self {
        Self {
            destroyed: vec![key],
            ..Self::default()
        }
    }

    /// The effects of a temporal write: the milestones it opens, each with
    /// its intervals, the rows of its own it removes, and what it leaves of
    /// each predecessor it changes.
    pub(crate) fn temporal(
        opened: Vec<(MilestoneTarget, TemporalIntervals)>,
        removed: Vec<MilestoneTarget>,
        derived: Vec<Derivation>,
    ) -> Self {
        Self {
            opened,
            removed,
            derived,
            ..Self::default()
        }
    }

    pub(crate) fn advances(&self) -> &[(ObjectStateKey, Version)] {
        &self.advanced
    }

    pub(crate) fn destructions(&self) -> &[ModelObjectKey] {
        &self.destroyed
    }

    pub(crate) fn openings(&self) -> &[(MilestoneTarget, TemporalIntervals)] {
        &self.opened
    }

    pub(crate) fn removals(&self) -> &[MilestoneTarget] {
        &self.removed
    }

    pub(crate) fn derivations(&self) -> &[Derivation] {
        &self.derived
    }
}

/// One write fully expanded: the steps it submits and what their success
/// publishes.
#[derive(Debug)]
pub(crate) struct SettledWrite {
    steps: Vec<PlannedStep>,
    effects: WriteEffects,
}

impl SettledWrite {
    pub(crate) fn new(steps: Vec<PlannedStep>, effects: WriteEffects) -> Self {
        Self { steps, effects }
    }

    pub(crate) fn into_parts(self) -> (Vec<PlannedStep>, WriteEffects) {
        (self.steps, self.effects)
    }
}

/// What a step does to one stored row: core's Planned Step kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum StepKind {
    /// Opens a row: a non-temporal object's, or a milestone.
    Insert,
    /// Assigns fields of a non-temporal object's row.
    Update,
    /// Removes a non-temporal object's row.
    Delete,
    /// Ends a milestone in Transaction Time at the attempt's instant.
    Close,
    /// Proves a milestone unchanged by matching it, changing nothing.
    TemporalGuard,
    /// Revises in place a milestone the attempt opened.
    TemporalRevision,
    /// Removes a milestone the attempt opened.
    TemporalRemoval,
}

impl StepKind {
    /// Whether the step addresses a milestone by its Milestone Target.
    pub(crate) fn addresses_milestone(self) -> bool {
        matches!(
            self,
            Self::Close | Self::TemporalGuard | Self::TemporalRevision | Self::TemporalRemoval
        )
    }

    /// Whether the step removes the row it addresses.
    pub(crate) fn removes(self) -> bool {
        matches!(self, Self::Delete | Self::TemporalRemoval)
    }
}

/// The state a step's row stood at before the step: what its address and
/// gate are read from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StartingState {
    /// A versioned row's version.
    Version(Version),
    /// A milestone's intervals.
    Intervals(TemporalIntervals),
}

/// What makes writes of one entity alike, fixed at planning:
/// alike writes may share a statement, which renders from this shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct EffectShape<'s> {
    pub(crate) kind: StepKind,
    /// The fields the step writes beside its key: an insert's opened
    /// fields, an update's or a revision's assignments with a versioned
    /// row's advanced version among them, a close's Transaction-Time end,
    /// a guard's Transaction-Time start, and none for a deletion or a
    /// removal.
    pub(crate) stated: &'s FieldSet,
    /// The field a gated step compares: the version field, or a
    /// milestone's Transaction-Time start.
    pub(crate) gate: Option<FieldPosition>,
}

/// How a step classifies an effect that affected fewer rows than it
/// expected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Shortfall {
    /// An ungated write that settles against no version.
    MissingTarget,
    /// An ungated write that started from a version or an observed
    /// milestone, which no gate could have caused to miss.
    StaleWrite,
    /// A gated write: a detected concurrent write, which a later attempt
    /// may not meet.
    OptimisticLockConflict,
    /// A write gated on the version its caller states: the caller's own
    /// failed precondition, which a later attempt would state again.
    FailedPrecondition,
}

/// One semantic effect of a write on one object's stored row.
#[derive(Debug)]
pub(crate) struct PlannedStep {
    key: ModelObjectKey,
    kind: StepKind,
    gate: Option<FieldPosition>,
    /// The fields the step's statement writes beside its key: an
    /// insert's opened fields, an update's or a revision's assignments, a
    /// close's Transaction-Time end and a guard's Transaction-Time start.
    stated: FieldSet,
    /// Each stated field's value: an opened milestone's endpoints and a
    /// close's Transaction-Time end in its intervals.
    row: EntityRow,
    starting: Option<StartingState>,
    on_shortfall: Shortfall,
}

impl PlannedStep {
    /// An opening of the row `row` states, a milestone's with its
    /// intervals.
    pub(crate) fn insert(key: ModelObjectKey, row: EntityRow) -> Self {
        Self {
            key,
            kind: StepKind::Insert,
            gate: None,
            stated: row.fields().clone(),
            row,
            starting: None,
            on_shortfall: Shortfall::MissingTarget,
        }
    }

    /// An update of a non-temporal row assigning what `row` states, from
    /// the version `starting` where the row is versioned, gated on the
    /// version field `gate`.
    pub(crate) fn update(
        key: ModelObjectKey,
        gate: Option<FieldPosition>,
        row: EntityRow,
        starting: Option<Version>,
        on_shortfall: Shortfall,
    ) -> Self {
        Self {
            key,
            kind: StepKind::Update,
            gate,
            stated: row.fields().clone(),
            row,
            starting: starting.map(StartingState::Version),
            on_shortfall,
        }
    }

    /// A deletion of a non-temporal row.
    pub(crate) fn delete(
        key: ModelObjectKey,
        gate: Option<FieldPosition>,
        starting: Option<Version>,
        on_shortfall: Shortfall,
    ) -> Self {
        Self {
            key,
            kind: StepKind::Delete,
            gate,
            stated: FieldSet::default(),
            row: EntityRow::default(),
            starting: starting.map(StartingState::Version),
            on_shortfall,
        }
    }

    /// The close of the milestone `target` names at `instant`, which its
    /// Transaction-Time end field `end` takes.
    pub(crate) fn close(target: MilestoneStep, end: FieldPosition, instant: Timestamp) -> Self {
        let closed = TemporalIntervals::new(
            TemporalInterval::new(
                target.starting.tx_interval().start(),
                TemporalBound::At(instant),
            ),
            target.starting.valid_interval(),
        );
        target.step(
            StepKind::Close,
            std::iter::once(end).collect(),
            EntityRow::default().with_intervals(Some(closed)),
        )
    }

    /// A guard of the gated milestone `target` names, which assigns its
    /// gated Transaction-Time start to itself.
    pub(crate) fn guard(target: MilestoneStep) -> Self {
        let start = target.gate.unwrap_or_else(|| unreachable!());
        target.step(
            StepKind::TemporalGuard,
            std::iter::once(start).collect(),
            EntityRow::default(),
        )
    }

    /// A revision in place of the milestone `target` names, assigning what
    /// `assigned` states and, where `moved` names it, its Valid-Time start
    /// field the start of the intervals it moves the milestone to.
    pub(crate) fn revision(
        target: MilestoneStep,
        assigned: EntityRow,
        moved: Option<(FieldPosition, TemporalIntervals)>,
    ) -> Self {
        let stated = moved.map_or_else(
            || assigned.fields().clone(),
            |(start, _)| assigned.fields().union(&std::iter::once(start).collect()),
        );
        let row = assigned.with_intervals(moved.map(|(_, intervals)| intervals));
        target.step(StepKind::TemporalRevision, stated, row)
    }

    /// A removal of the milestone `target` names.
    pub(crate) fn removal(target: MilestoneStep) -> Self {
        target.step(
            StepKind::TemporalRemoval,
            FieldSet::default(),
            EntityRow::default(),
        )
    }

    pub(crate) fn kind(&self) -> StepKind {
        self.kind
    }

    pub(crate) fn shape(&self) -> EffectShape<'_> {
        EffectShape {
            kind: self.kind,
            stated: &self.stated,
            gate: self.gate,
        }
    }

    /// The entity whose row the step writes.
    pub(crate) fn entity(&self) -> EntityId {
        self.key.entity()
    }

    pub(crate) fn key(&self) -> &ModelObjectKey {
        &self.key
    }

    /// The fields the step states beside its key, each with its value.
    pub(crate) fn row(&self) -> &EntityRow {
        &self.row
    }

    /// The version a versioned row's update or deletion starts from.
    pub(crate) fn starting_version(&self) -> Option<Version> {
        match self.starting? {
            StartingState::Version(version) => Some(version),
            StartingState::Intervals(_) => None,
        }
    }

    /// The Transaction-Time start of the milestone the step addresses.
    pub(crate) fn starting_tx_start(&self) -> Option<Timestamp> {
        match self.starting? {
            StartingState::Intervals(intervals) => Some(intervals.tx_interval().start()),
            StartingState::Version(_) => None,
        }
    }

    /// The field the step's gate compares, where it gates.
    pub(crate) fn gate(&self) -> Option<FieldPosition> {
        self.gate.filter(|_| self.starting.is_some())
    }

    pub(crate) fn on_shortfall(&self) -> Shortfall {
        self.on_shortfall
    }

    /// How many rows the step must affect, for a step that expects a count:
    /// its row alone, for any step but an insert.
    pub(crate) fn expected_rows(&self) -> Option<u64> {
        (self.kind != StepKind::Insert).then_some(1)
    }
}

/// What every step addressing one milestone shares: the object, the
/// milestone's intervals before the step, the Transaction-Time start field
/// its gate compares where its strategy gates, and how its shortfall is
/// classified.
#[derive(Debug, Clone)]
pub(crate) struct MilestoneStep {
    pub(crate) key: ModelObjectKey,
    pub(crate) starting: TemporalIntervals,
    pub(crate) gate: Option<FieldPosition>,
    pub(crate) on_shortfall: Shortfall,
}

impl MilestoneStep {
    /// A step whose row carries the intervals it leaves the milestone at:
    /// `row`'s, or the starting ones where it moves no endpoint. Their
    /// Valid-Time end, which no step moves, is the one the address compares.
    fn step(self, kind: StepKind, stated: FieldSet, row: EntityRow) -> PlannedStep {
        let intervals = row.intervals().copied().unwrap_or(self.starting);
        PlannedStep {
            key: self.key,
            kind,
            gate: self.gate,
            stated,
            row: row.with_intervals(Some(intervals)),
            starting: Some(StartingState::Intervals(self.starting)),
            on_shortfall: self.on_shortfall,
        }
    }
}

/// Adjacent steps of one Write Group that one statement submits: steps of
/// one entity and one shape, or a step alone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StatementSpan {
    steps: Range<usize>,
    /// Whether the steps are the planner's one collapsed unit of unversioned
    /// effects assigning equal values, whose statement owns one aggregate
    /// count for all of them.
    collapsed: bool,
}

impl StatementSpan {
    pub(crate) fn new(steps: Range<usize>, collapsed: bool) -> Self {
        Self { steps, collapsed }
    }

    pub(crate) fn steps(&self) -> Range<usize> {
        self.steps.clone()
    }

    pub(crate) fn is_collapsed(&self) -> bool {
        self.collapsed
    }
}
