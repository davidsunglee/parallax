//! One object as its Inheritance Family names it, which the buffer and the
//! write order key their writes by.

use crate::model::EntityMetadata;
use crate::object_key::ModelObjectKey;

/// One object by its Inheritance Family's key: its key values under the
/// family's root, whose entities share one key space, so two entities of one
/// family sharing a key value name one object and two unrelated entities
/// never do.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct FamilyKey(ModelObjectKey);

impl FamilyKey {
    /// The object `key` names by its family's key, whichever concrete entity
    /// of that family it names. `entity` is any entity of the key's model.
    pub(super) fn of(key: &ModelObjectKey, entity: EntityMetadata<'_>) -> Self {
        let root = entity.entity_by_id(key.entity()).family_root().id();
        Self(ModelObjectKey::new(root, key.values().into()))
    }
}
