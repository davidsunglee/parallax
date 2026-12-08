use std::collections::HashMap;
use std::sync::Arc;

use super::declaration::{AttributeDeclaration, PersistenceMode, StorageLayout};
use super::family::{Inheritance, MisplacedFamilyFact};
use super::identity::{EntityIdentity, Name};
use super::relationship::{Cardinality, NullPlacement, SortDirection};
use super::temporal::{TemporalDimension, Temporality};

/// The resolved model, built once by resolution and never copied: a candidate
/// owns it, and accepting the candidate moves it behind a [`DomainModel`].
#[derive(Debug)]
pub(crate) struct Model {
    pub(crate) entities: Vec<EntityData>,
    pub(crate) by_identity: HashMap<EntityIdentity, EntityId>,
}

/// An entity in the resolved model. `declared_` fields hold what the entity's
/// own declaration says. The fields after them hold what is true of the
/// entity: its ancestors' members and its family root's settings included.
#[derive(Debug)]
pub(crate) struct EntityData {
    pub(crate) identity: EntityIdentity,
    pub(crate) table: Option<Name>,
    pub(crate) declared_persistence: Option<PersistenceMode>,
    pub(crate) declared_temporality: Option<Temporality>,
    pub(crate) declared_layout: Option<StorageLayout>,
    /// The authored attributes, then the endpoints of the declared axes, which
    /// start at `authored_attributes`.
    pub(crate) declared_attributes: Vec<AttributeDeclaration>,
    pub(crate) authored_attributes: usize,
    pub(crate) declared_as_of_axes: Vec<AsOfAxisData>,
    pub(crate) declared_relationships: Vec<RelationshipData>,
    pub(crate) declared_inheritance: Option<Inheritance<EntityId>>,
    pub(crate) misplaced: Vec<MisplacedFamilyFact>,
    /// The derived primary-key index, if any, then the authored indices,
    /// which start at `authored_from`. Indices are never inherited.
    pub(crate) indices: Vec<IndexData>,
    pub(crate) authored_from: usize,
    pub(crate) index_by_name: HashMap<Name, usize>,
    /// Every attribute, root first: each points at its declaring entity's
    /// value, so nothing inherited is copied and provenance is kept.
    pub(crate) attributes: Vec<AttributeId>,
    pub(crate) attribute_by_name: HashMap<Name, AttributeId>,
    /// Every relationship, root first, as `attributes` holds attributes.
    pub(crate) relationships: Vec<RelationshipId>,
    pub(crate) relationship_by_name: HashMap<Name, RelationshipId>,
    pub(crate) primary_key: Option<AttributeId>,
    pub(crate) version: Option<AttributeId>,
    pub(crate) persistence: PersistenceMode,
    pub(crate) temporality: Temporality,
    /// The entity whose root-owned settings this one reads, its As-Of Axes
    /// among them: its family root, or itself outside a family or on a cycle.
    pub(crate) root: EntityId,
}

#[derive(Debug)]
pub(crate) struct IndexData {
    pub(crate) name: Name,
    pub(crate) attributes: Vec<AttributeId>,
    pub(crate) unique: bool,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct AsOfAxisData {
    pub(crate) dimension: TemporalDimension,
    pub(crate) start: AttributeId,
    pub(crate) end: AttributeId,
}

/// A relationship with every reference it makes resolved, but for the join
/// source, which the Relationship Rule Set judges.
#[derive(Debug)]
pub(crate) struct RelationshipData {
    pub(crate) name: Name,
    pub(crate) form: RelationshipForm,
    pub(crate) order_by: Vec<OrderData>,
}

#[derive(Debug)]
pub(crate) enum RelationshipForm {
    Defining {
        cardinality: Cardinality,
        join: JoinData,
        dependent: bool,
    },
    Reverse {
        reverse_of: RelationshipId,
    },
}

#[derive(Debug)]
pub(crate) struct JoinData {
    pub(crate) source: JoinSource,
    /// The entity the declaration names, at which the target attribute,
    /// perhaps inherited there, is addressed.
    pub(crate) target_entity: EntityId,
    pub(crate) target: AttributeId,
}

/// A join source: the attribute the declaring entity has under the name, or
/// the name alone when it has none.
#[derive(Debug)]
pub(crate) enum JoinSource {
    Attribute(AttributeId),
    Unresolved(Name),
}

/// An ordering term, whose attribute is addressed at the entity the
/// relationship reaches.
#[derive(Debug)]
pub(crate) struct OrderData {
    pub(crate) attribute: AttributeId,
    pub(crate) direction: SortDirection,
    pub(crate) nulls: NullPlacement,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct EntityId(pub(crate) usize);

/// An attribute by the entity that declares it and its position there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct AttributeId {
    pub(crate) entity: EntityId,
    pub(crate) position: usize,
}

/// A relationship by the entity that declares it and its position there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct RelationshipId {
    pub(crate) entity: EntityId,
    pub(crate) position: usize,
}

/// A resolved model that formation has not judged yet.
#[derive(Debug)]
pub(crate) struct CandidateDomainModel(Model);

/// A model formation accepted: the only value later stages read.
#[derive(Debug, Clone)]
pub struct DomainModel(Arc<Model>);

impl Model {
    pub(crate) fn entity(&self, id: EntityId) -> &EntityData {
        &self.entities[id.0]
    }

    pub(crate) fn attribute(&self, id: AttributeId) -> &AttributeDeclaration {
        &self.entity(id.entity).declared_attributes[id.position]
    }

    pub(crate) fn relationship(&self, id: RelationshipId) -> &RelationshipData {
        &self.entity(id.entity).declared_relationships[id.position]
    }
}

impl EntityData {
    pub(crate) fn parent(&self) -> Option<EntityId> {
        self.declared_inheritance
            .as_ref()
            .and_then(Inheritance::parent)
            .copied()
    }
}

impl CandidateDomainModel {
    pub(crate) fn new(model: Model) -> Self {
        Self(model)
    }

    pub(crate) fn model(&self) -> &Model {
        &self.0
    }

    pub(crate) fn accept(self) -> DomainModel {
        DomainModel(Arc::new(self.0))
    }
}

impl DomainModel {
    pub(crate) fn model(&self) -> &Model {
        &self.0
    }
}
