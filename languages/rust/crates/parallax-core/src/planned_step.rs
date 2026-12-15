//! Planned steps: what finalized writes do to stored rows, what makes two
//! writes alike, the spans of steps one statement submits, the observed
//! states of the objects they address, and what each settled write's
//! success publishes.

use std::ops::Range;

use crate::model::{EntityId, MemberPosition};
use crate::temporal_read::{TemporalBound, TemporalIntervals};
use crate::value::{EntityRow, MemberMask, ObjectKey};
use crate::version::Version;

/// One observed state of an object: its key and the version a read of it
/// observed.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct ObjectStateKey {
    key: ObjectKey,
    version: Version,
}

impl ObjectStateKey {
    pub(crate) fn new(key: ObjectKey, version: Version) -> Self {
        Self { key, version }
    }

    pub(crate) fn key(&self) -> &ObjectKey {
        &self.key
    }
}

/// One milestone's address: its object's key and the end of each interval
/// it holds, without its starts or its members.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct MilestoneTarget {
    key: ObjectKey,
    tx_end: TemporalBound,
    valid_end: Option<TemporalBound>,
}

impl MilestoneTarget {
    /// The address of the milestone of the object `key` whose intervals
    /// are `intervals`.
    pub(crate) fn of(key: ObjectKey, intervals: &TemporalIntervals) -> Self {
        Self {
            key,
            tx_end: intervals.tx_interval().end(),
            valid_end: intervals.valid_interval().map(|valid| valid.end()),
        }
    }
}

/// What a settled write's success publishes to the attempt: the version
/// each versioned update left the state it started from at, the objects
/// keyed deletions removed and the milestones openings stored.
#[derive(Debug, Default)]
pub(crate) struct WriteEffects {
    advanced: Vec<(ObjectStateKey, Version)>,
    destroyed: Vec<ObjectKey>,
    opened: Vec<MilestoneTarget>,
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
    pub(crate) fn destroyed(key: ObjectKey) -> Self {
        Self {
            destroyed: vec![key],
            ..Self::default()
        }
    }

    /// An opening of the milestone `target` addresses.
    pub(crate) fn opened(target: MilestoneTarget) -> Self {
        Self {
            opened: vec![target],
            ..Self::default()
        }
    }

    pub(crate) fn advances(&self) -> &[(ObjectStateKey, Version)] {
        &self.advanced
    }

    pub(crate) fn destructions(&self) -> &[ObjectKey] {
        &self.destroyed
    }

    pub(crate) fn openings(&self) -> &[MilestoneTarget] {
        &self.opened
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

/// What a write does to its object's row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum ChangeKind {
    Insert,
    Update,
    Delete,
}

/// What makes writes of one entity alike, fixed at planning:
/// alike writes may share a statement, which renders from this shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct EffectShape<'s> {
    pub(crate) change: ChangeKind,
    /// The members the write states beside its key: an insert's opened
    /// members, an update's assignments with a versioned row's advanced
    /// version among them, and none for a deletion. They are its row's.
    pub(crate) stated: &'s MemberMask,
    /// The version member a gated update or deletion compares.
    pub(crate) gate: Option<MemberPosition>,
}

/// How a step classifies an update or a deletion that affected fewer rows
/// than it expected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Shortfall {
    /// An ungated write that settles against no version.
    MissingTarget,
    /// An ungated write that started from a version, which no gate could
    /// have caused to miss.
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
    key: ObjectKey,
    change: ChangeKind,
    gate: Option<MemberPosition>,
    /// The members the step states beside its key, each with its value.
    row: EntityRow,
    /// The version the write of a versioned object starts from.
    version: Option<Version>,
    on_shortfall: Shortfall,
}

impl PlannedStep {
    pub(crate) fn new(
        key: ObjectKey,
        (change, gate): (ChangeKind, Option<MemberPosition>),
        row: EntityRow,
        version: Option<Version>,
        on_shortfall: Shortfall,
    ) -> Self {
        Self {
            key,
            change,
            gate,
            row,
            version,
            on_shortfall,
        }
    }

    pub(crate) fn shape(&self) -> EffectShape<'_> {
        EffectShape {
            change: self.change,
            stated: self.row.members(),
            gate: self.gate,
        }
    }

    /// The entity whose row the step writes.
    pub(crate) fn entity(&self) -> EntityId {
        self.key.entity()
    }

    pub(crate) fn key(&self) -> &ObjectKey {
        &self.key
    }

    /// The members the step states beside its key, each with its value.
    pub(crate) fn row(&self) -> &EntityRow {
        &self.row
    }

    /// The version the step starts from, for a versioned object's update or
    /// deletion.
    pub(crate) fn version(&self) -> Option<Version> {
        match self.change {
            ChangeKind::Insert => None,
            ChangeKind::Update | ChangeKind::Delete => self.version,
        }
    }

    /// The version member the step's gate compares and the version it
    /// binds, where its shape gates.
    pub(crate) fn gate(&self) -> Option<(MemberPosition, Version)> {
        self.gate.zip(self.version())
    }

    pub(crate) fn on_shortfall(&self) -> Shortfall {
        self.on_shortfall
    }

    /// How many rows the step must affect, for a step that expects a count:
    /// its object's one row, for an update or a deletion.
    pub(crate) fn expected_rows(&self) -> Option<u64> {
        match self.change {
            ChangeKind::Insert => None,
            ChangeKind::Update | ChangeKind::Delete => Some(1),
        }
    }
}

/// Adjacent steps of one Write Group that one statement submits: steps of
/// one entity and one shape, or a step alone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EffectSpan {
    steps: Range<usize>,
    /// Whether the steps are the planner's one membership of unversioned
    /// effects assigning equal values, whose statement owns one aggregate
    /// count for all of them.
    membership: bool,
}

impl EffectSpan {
    pub(crate) fn new(steps: Range<usize>, membership: bool) -> Self {
        Self { steps, membership }
    }

    pub(crate) fn steps(&self) -> Range<usize> {
        self.steps.clone()
    }

    pub(crate) fn is_membership(&self) -> bool {
        self.membership
    }
}
