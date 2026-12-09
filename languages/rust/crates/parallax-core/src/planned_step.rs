//! Planned steps: what a finalized write does to stored rows, and the key
//! that identifies the object it addresses.

use std::fmt;
use std::hash::{Hash, Hasher};

use crate::concurrency::gate;
use crate::model::{EntityId, EntityMetadata, MemberPosition};
use crate::value::{EntityRow, Value};
use crate::version::Version;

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

/// One semantic effect of a write on stored rows.
#[derive(Debug)]
pub(crate) enum PlannedStep {
    /// Opens the row, with the members it holds present.
    Insert { key: ObjectKey, row: EntityRow },
    /// Revises the object's row: its present members beside the key are the
    /// assignments, a versioned row's advanced version among them.
    Update {
        key: ObjectKey,
        row: EntityRow,
        observed: Option<Version>,
    },
    /// Removes the object's row, which `row` names by its key alone.
    Delete {
        key: ObjectKey,
        row: EntityRow,
        observed: Option<Version>,
    },
}

impl PlannedStep {
    pub(crate) fn key(&self) -> &ObjectKey {
        match self {
            Self::Insert { key, .. } | Self::Update { key, .. } | Self::Delete { key, .. } => key,
        }
    }

    pub(crate) fn row(&self) -> &EntityRow {
        match self {
            Self::Insert { row, .. } | Self::Update { row, .. } | Self::Delete { row, .. } => row,
        }
    }

    /// The state the step settles against: the version its source's
    /// authority reaches, for a versioned object's update or deletion.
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

    /// How many rows the step must affect, for a step that expects a count.
    pub(crate) fn expected_rows(&self) -> Option<u64> {
        match self {
            Self::Insert { .. } => None,
            Self::Update { .. } | Self::Delete { .. } => Some(1),
        }
    }
}
