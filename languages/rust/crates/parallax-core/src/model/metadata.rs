//! The cursors every reader of a model uses: export, the drift check and
//! applications alike.

use super::declaration::{AttributeDeclaration, PersistenceMode};
use super::domain_model::{AttributeId, DomainModel, EntityData, EntityId, IndexData, Model};
use super::identity::EntityIdentity;
use crate::NeutralType;

/// An entity of an accepted model.
#[derive(Debug, Clone, Copy)]
pub struct EntityMetadata<'m> {
    model: &'m Model,
    id: EntityId,
}

/// An attribute of an accepted model.
#[derive(Debug, Clone, Copy)]
pub struct AttributeMetadata<'m> {
    attribute: &'m AttributeDeclaration,
}

/// An index of an accepted model.
#[derive(Debug, Clone, Copy)]
pub struct IndexMetadata<'m> {
    model: &'m Model,
    index: &'m IndexData,
}

impl DomainModel {
    /// The entities in canonical order: by namespace, then name.
    pub fn entities(&self) -> impl ExactSizeIterator<Item = EntityMetadata<'_>> {
        let model = self.model();
        (0..model.entities.len()).map(move |position| EntityMetadata {
            model,
            id: EntityId(position),
        })
    }

    #[must_use]
    pub fn entity(&self, identity: &EntityIdentity) -> Option<EntityMetadata<'_>> {
        let model = self.model();
        model
            .by_identity
            .get(identity)
            .map(|&id| EntityMetadata { model, id })
    }
}

impl<'m> EntityMetadata<'m> {
    fn data(&self) -> &'m EntityData {
        self.model.entity(self.id)
    }

    fn attribute_metadata(&self, id: AttributeId) -> AttributeMetadata<'m> {
        AttributeMetadata {
            attribute: self.model.attribute(id),
        }
    }

    #[must_use]
    pub fn identity(&self) -> &'m EntityIdentity {
        &self.data().identity
    }

    #[must_use]
    pub fn table(&self) -> Option<&'m str> {
        self.data().table.as_deref()
    }

    #[must_use]
    pub fn persistence(&self) -> PersistenceMode {
        self.data().declared_persistence.unwrap_or_default()
    }

    /// Every attribute the entity has, in declaration order.
    pub fn attributes(&self) -> impl Iterator<Item = AttributeMetadata<'m>> {
        let entity = *self;
        self.data()
            .attributes
            .iter()
            .map(move |&id| entity.attribute_metadata(id))
    }

    /// The attributes the entity's own declaration holds.
    pub fn declared_attributes(&self) -> impl Iterator<Item = AttributeMetadata<'m>> {
        self.data()
            .declared_attributes
            .iter()
            .map(|attribute| AttributeMetadata { attribute })
    }

    #[must_use]
    pub fn attribute(&self, name: &str) -> Option<AttributeMetadata<'m>> {
        self.data()
            .attribute_by_name
            .get(name)
            .map(|&id| self.attribute_metadata(id))
    }

    #[must_use]
    #[expect(
        clippy::missing_panics_doc,
        reason = "formation accepts only an entity with exactly one primary key"
    )]
    pub fn primary_key(&self) -> AttributeMetadata<'m> {
        #[expect(
            clippy::expect_used,
            reason = "formation accepts only an entity with exactly one primary key"
        )]
        let id = self
            .data()
            .primary_key
            .expect("an accepted entity has a primary key");
        self.attribute_metadata(id)
    }

    /// The derived primary-key index first, then the authored indices.
    pub fn indices(&self) -> impl Iterator<Item = IndexMetadata<'m>> {
        let model = self.model;
        self.data()
            .indices
            .iter()
            .map(move |index| IndexMetadata { model, index })
    }

    /// The indices the entity's declaration authored.
    pub fn authored_indices(&self) -> impl Iterator<Item = IndexMetadata<'m>> {
        let model = self.model;
        let data = self.data();
        data.indices[data.authored_from..]
            .iter()
            .map(move |index| IndexMetadata { model, index })
    }

    /// The derived or authored index of this name.
    #[must_use]
    pub fn index(&self, name: &str) -> Option<IndexMetadata<'m>> {
        let data = self.data();
        data.index_by_name.get(name).map(|&position| IndexMetadata {
            model: self.model,
            index: &data.indices[position],
        })
    }
}

impl<'m> AttributeMetadata<'m> {
    #[must_use]
    pub fn name(&self) -> &'m str {
        &self.attribute.name
    }

    #[must_use]
    pub fn neutral_type(&self) -> NeutralType {
        self.attribute.neutral_type
    }

    #[must_use]
    pub fn column(&self) -> &'m str {
        &self.attribute.column
    }

    #[must_use]
    pub fn is_primary_key(&self) -> bool {
        self.attribute.primary_key
    }

    #[must_use]
    pub fn nullable(&self) -> bool {
        self.attribute.nullable
    }

    #[must_use]
    pub fn read_only(&self) -> bool {
        self.attribute.read_only
    }

    #[must_use]
    pub fn max_length(&self) -> Option<u32> {
        self.attribute.max_length
    }
}

impl<'m> IndexMetadata<'m> {
    #[must_use]
    pub fn name(&self) -> &'m str {
        &self.index.name
    }

    /// The index's components, in order.
    pub fn attributes(&self) -> impl Iterator<Item = AttributeMetadata<'m>> {
        let model = self.model;
        self.index
            .attributes
            .iter()
            .map(move |&id| AttributeMetadata {
                attribute: model.attribute(id),
            })
    }

    #[must_use]
    pub fn unique(&self) -> bool {
        self.index.unique
    }
}
