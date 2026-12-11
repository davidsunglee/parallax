//! Planned steps: what finalized writes do to stored rows, what makes two
//! writes alike, the spans of steps one statement submits, and the observed
//! states of the objects they address.

use std::ops::Range;

use crate::model::{EntityId, MemberPosition};
use crate::value::{MemberMask, ObjectKey, Value};
use crate::version::Version;

/// What one placeholder of a write binds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Bound {
    /// The value the statement's steps hold for the member, which is the
    /// same in each.
    Member(MemberPosition),
    /// The value each of the statement's steps holds for the member, in step
    /// order, as one array.
    Each(MemberPosition),
    /// The version the gate of the statement's one step compares.
    Gate,
    /// The version each of the statement's steps' gates compares, in step
    /// order, as one array.
    EachGate,
}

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

/// What a write does to its object's row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum ChangeKind {
    Insert,
    Update,
    Delete,
}

/// What makes writes of one entity alike, fixed when a write is admitted:
/// alike writes may share a statement, which renders from this shape.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct EffectShape {
    pub(crate) change: ChangeKind,
    /// The members the write states beside its key: an insert's opened
    /// members, an update's assignments with a versioned row's advanced
    /// version among them, and none for a deletion.
    pub(crate) stated: MemberMask,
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
    shape: EffectShape,
    key: ObjectKey,
    /// One for each of the shape's stated members, in member order.
    values: Box<[Value]>,
    /// The version the write of a versioned object starts from.
    version: Option<Version>,
    on_shortfall: Shortfall,
}

impl PlannedStep {
    pub(crate) fn new(
        shape: EffectShape,
        key: ObjectKey,
        values: Box<[Value]>,
        version: Option<Version>,
        on_shortfall: Shortfall,
    ) -> Self {
        Self {
            shape,
            key,
            values,
            version,
            on_shortfall,
        }
    }

    pub(crate) fn shape(&self) -> &EffectShape {
        &self.shape
    }

    /// The entity whose row the step writes.
    pub(crate) fn entity(&self) -> EntityId {
        self.key.entity()
    }

    pub(crate) fn key(&self) -> &ObjectKey {
        &self.key
    }

    /// The values the step states, one for each of its shape's stated
    /// members, in member order.
    pub(crate) fn values(&self) -> &[Value] {
        &self.values
    }

    /// The version the step starts from, for a versioned object's update or
    /// deletion.
    pub(crate) fn version(&self) -> Option<Version> {
        match self.shape.change {
            ChangeKind::Insert => None,
            ChangeKind::Update | ChangeKind::Delete => self.version,
        }
    }

    /// The version member the step's gate compares and the version it
    /// binds, where its shape gates.
    pub(crate) fn gate(&self) -> Option<(MemberPosition, Version)> {
        self.shape.gate.zip(self.version())
    }

    pub(crate) fn on_shortfall(&self) -> Shortfall {
        self.on_shortfall
    }

    /// How many rows the step must affect, for a step that expects a count:
    /// its object's one row, for an update or a deletion.
    pub(crate) fn expected_rows(&self) -> Option<u64> {
        match self.shape.change {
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
