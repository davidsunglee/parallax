//! Planned steps: what finalized writes do to stored rows, what makes two
//! writes alike, and the observed states of the objects they address.

use crate::model::{EntityId, MemberPosition};
use crate::value::{MemberMask, ObjectKey, Value};
use crate::version::Version;

/// What one placeholder of a write binds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Bound {
    /// The value the step's objects hold for the member, which is the same
    /// in each.
    Member(MemberPosition),
    /// The value each of the step's objects holds for the member, in the
    /// step's order, as one array.
    Each(MemberPosition),
    /// The version the step's gate compares.
    Gate,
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

/// One semantic effect of writes on stored rows: of one object, or of
/// several objects of one entity whose like writes the planner collapsed
/// into one statement.
#[derive(Debug)]
pub(crate) struct PlannedStep {
    shape: EffectShape,
    /// Each object's key and the values its write states, one for each of
    /// the shape's stated members, in member order, in the order the writes
    /// were admitted. A collapsed update assigns each the same values.
    objects: Box<[(ObjectKey, Box<[Value]>)]>,
    /// The version the write of a versioned object starts from, which never
    /// collapses.
    version: Option<Version>,
    on_shortfall: Shortfall,
}

impl PlannedStep {
    pub(crate) fn new(
        shape: EffectShape,
        objects: Box<[(ObjectKey, Box<[Value]>)]>,
        version: Option<Version>,
        on_shortfall: Shortfall,
    ) -> Self {
        Self {
            shape,
            objects,
            version,
            on_shortfall,
        }
    }

    pub(crate) fn shape(&self) -> &EffectShape {
        &self.shape
    }

    /// The entity whose rows the step writes.
    pub(crate) fn entity(&self) -> EntityId {
        self.objects[0].0.entity()
    }

    /// Each object's key and stated values, in the step's order.
    pub(crate) fn objects(&self) -> impl ExactSizeIterator<Item = (&ObjectKey, &[Value])> {
        self.objects
            .iter()
            .map(|(key, values)| (key, values.as_ref()))
    }

    /// Each object's key, in the step's order.
    pub(crate) fn keys(&self) -> impl ExactSizeIterator<Item = &ObjectKey> {
        self.objects.iter().map(|(key, _)| key)
    }

    /// Whether the step writes several objects in one statement.
    pub(crate) fn is_collapsed(&self) -> bool {
        self.objects.len() > 1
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
    /// one for each object it updates or deletes.
    pub(crate) fn expected_rows(&self) -> Option<u64> {
        match self.shape.change {
            ChangeKind::Insert => None,
            ChangeKind::Update | ChangeKind::Delete => u64::try_from(self.objects.len()).ok(),
        }
    }
}
