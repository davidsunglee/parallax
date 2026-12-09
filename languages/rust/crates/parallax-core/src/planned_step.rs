//! Planned steps: what finalized writes do to stored rows, and the keys
//! that identify the objects they address.

use std::fmt;
use std::hash::{Hash, Hasher};

use crate::concurrency::gate;
use crate::model::{EntityId, EntityMetadata, MemberPosition};
use crate::value::{EntityRow, Value};
use crate::version::Version;

/// What one placeholder of a write binds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Bound {
    /// The value the step's rows hold for the member, which is the same in
    /// each.
    Member(MemberPosition),
    /// The value each of the step's rows holds for the member, in the step's
    /// order, as one array.
    Each(MemberPosition),
    /// The version the step's gate compares.
    Gate,
}

/// An object's identity: its entity and its primary-key values, in key
/// order.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ObjectKey {
    entity: EntityId,
    values: Box<[Value]>,
}

impl ObjectKey {
    /// The key of the object `row` states, read from the entity's key
    /// members.
    pub(crate) fn of(entity: EntityMetadata<'_>, row: &EntityRow) -> Self {
        Self {
            entity: entity.id(),
            values: entity
                .key_members()
                .map(|member| row.get(member).cloned().unwrap_or(Value::Null))
                .collect(),
        }
    }

    pub(crate) fn entity(&self) -> EntityId {
        self.entity
    }
}

/// Key values are admitted values, and a key holds no float, so equality is
/// reflexive.
impl Eq for ObjectKey {}

/// A key holds integers, text or UUIDs, which hash by value; any other
/// value hashes by its kind alone, which equality still tells apart.
impl Hash for ObjectKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.entity.hash(state);
        self.values.iter().for_each(|value| {
            let integer = match value {
                Value::Int32(key) => Some(i64::from(*key)),
                Value::Int64(key) => Some(*key),
                _ => None,
            };
            let text = match value {
                Value::String(key) => Some(key.as_str()),
                _ => None,
            };
            let uuid = match value {
                Value::Uuid(key) => Some(key),
                _ => None,
            };
            (std::mem::discriminant(value), integer, text, uuid).hash(state);
        });
    }
}

impl fmt::Display for ObjectKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_list().entries(self.values.iter()).finish()
    }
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

/// One semantic effect of writes on stored rows: of one object, or of
/// several objects of one entity whose like writes the planner collapsed
/// into one statement.
#[derive(Debug)]
pub(crate) enum PlannedStep {
    /// Opens each object's row, with the members it holds present.
    Insert { objects: Objects },
    /// Revises each object's row: its present members beside the key are the
    /// assignments, a versioned row's advanced version among them.
    Update {
        objects: Objects,
        observed: Option<Version>,
    },
    /// Removes each object's row, which its row names by its key alone.
    Delete {
        objects: Objects,
        observed: Option<Version>,
    },
}

/// The objects a step writes, at least one, in the order their writes were
/// admitted: each object's key and the row its write states. The rows of
/// several objects present the same members, and an update assigns each
/// the same values.
#[derive(Debug)]
pub(crate) struct Objects(Box<[(ObjectKey, EntityRow)]>);

impl FromIterator<(ObjectKey, EntityRow)> for Objects {
    fn from_iter<I: IntoIterator<Item = (ObjectKey, EntityRow)>>(objects: I) -> Self {
        Self(objects.into_iter().collect())
    }
}

impl PlannedStep {
    fn objects(&self) -> &Objects {
        match self {
            Self::Insert { objects }
            | Self::Update { objects, .. }
            | Self::Delete { objects, .. } => objects,
        }
    }

    /// The entity whose rows the step writes.
    pub(crate) fn entity(&self) -> EntityId {
        self.objects().0[0].0.entity()
    }

    /// Each object's key, in the step's order.
    pub(crate) fn keys(&self) -> impl ExactSizeIterator<Item = &ObjectKey> {
        self.objects().0.iter().map(|(key, _)| key)
    }

    /// Each object's row, in the step's order.
    pub(crate) fn rows(&self) -> impl ExactSizeIterator<Item = &EntityRow> {
        self.objects().0.iter().map(|(_, row)| row)
    }

    /// The first object's row, whose present members and assigned values
    /// every row of the step shares.
    pub(crate) fn row(&self) -> &EntityRow {
        &self.objects().0[0].1
    }

    /// Whether the step writes several objects in one statement.
    pub(crate) fn is_collapsed(&self) -> bool {
        self.objects().0.len() > 1
    }

    /// The state the step settles against: the version its source's
    /// authority reaches, for a versioned object's update or deletion, which
    /// never collapses.
    pub(crate) fn observed(&self) -> Option<Version> {
        match self {
            Self::Insert { .. } => None,
            Self::Update { observed, .. } | Self::Delete { observed, .. } => *observed,
        }
    }

    /// The version member the step's gate compares and the version it
    /// binds: its observation, where its entity's strategy gates on one.
    pub(crate) fn gate(&self, entity: EntityMetadata<'_>) -> Option<(MemberPosition, Version)> {
        gate(entity).zip(self.observed())
    }

    /// The members the step's statement writes or addresses, in member
    /// order.
    pub(crate) fn members(&self) -> Box<[MemberPosition]> {
        self.row().present().map(|(member, _)| member).collect()
    }

    /// How many rows the step must affect, for a step that expects a count:
    /// one for each object it updates or deletes.
    pub(crate) fn expected_rows(&self) -> Option<u64> {
        match self {
            Self::Insert { .. } => None,
            Self::Update { objects, .. } | Self::Delete { objects, .. } => {
                u64::try_from(objects.0.len()).ok()
            }
        }
    }
}
