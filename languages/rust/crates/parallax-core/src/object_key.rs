//! An object's identity, and a value as a key or a join compares it.

use std::fmt;
use std::hash::{Hash, Hasher};

use crate::model::{EntityId, EntityMetadata, FieldPosition};
use crate::row::EntityRow;
use crate::value::Value;

/// A value as a key or a join compares it: equal values are one key. A key
/// or join field holds integers, text or UUIDs, which hash by value, and
/// never a float, so equality is reflexive; any other value hashes by its
/// kind alone, which equality still tells apart.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct KeyValue(pub(crate) Value);

impl Eq for KeyValue {}

impl Hash for KeyValue {
    fn hash<H: Hasher>(&self, state: &mut H) {
        hash_key(&self.0, state);
    }
}

/// An object's identity within its model: its entity, by the id the model
/// gives it, and its primary-key values, in key order.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ModelObjectKey {
    entity: EntityId,
    values: Box<[Value]>,
}

impl ModelObjectKey {
    /// The key of `entity`'s object whose key fields hold `values`, in key
    /// order.
    pub(crate) fn new(entity: EntityId, values: Box<[Value]>) -> Self {
        Self { entity, values }
    }

    /// The key of the object `row` states, read from the entity's key
    /// fields, or none where the row omits one.
    pub(crate) fn of(entity: EntityMetadata<'_>, row: &EntityRow) -> Option<Self> {
        Self::read(entity, |field| row.scalar(field).cloned().ok_or(())).ok()
    }

    /// The key of the object whose key fields hold what `value` reads.
    pub(crate) fn read<E>(
        entity: EntityMetadata<'_>,
        value: impl FnMut(FieldPosition) -> Result<Value, E>,
    ) -> Result<Self, E> {
        Ok(Self {
            entity: entity.id(),
            values: entity.key_fields().map(value).collect::<Result<_, _>>()?,
        })
    }

    pub(crate) fn entity(&self) -> EntityId {
        self.entity
    }

    /// The key's values, in key order.
    pub(crate) fn values(&self) -> &[Value] {
        &self.values
    }
}

/// A key holds no float, so equality is reflexive.
impl Eq for ModelObjectKey {}

/// A key hashes each of its values as a [`KeyValue`] is hashed.
impl Hash for ModelObjectKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.entity.hash(state);
        self.values.iter().for_each(|value| hash_key(value, state));
    }
}

impl fmt::Display for ModelObjectKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_list().entries(self.values.iter()).finish()
    }
}

fn hash_key<H: Hasher>(value: &Value, state: &mut H) {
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
}
