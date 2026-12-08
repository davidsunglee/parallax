//! The cursors every reader of a model uses: the Rule Sets, export, the drift
//! check and applications alike.

use std::marker::PhantomData;

use super::declaration::{
    AttributeDeclaration, KeySequence, Multiplicity, PersistenceMode, PrimaryKeyGeneration,
    StorageLayout,
};
use super::domain_model::{
    AsOfAxisData, AttributeId, CandidateDomainModel, DomainModel, EntityData, EntityId, IndexData,
    JoinData, JoinSource, Model, NestedData, OccurrenceData, OrderData, RelationshipData,
    RelationshipForm, RelationshipId, ShapeData, ShapeId, ValueObjectId,
};
use super::family::{Inheritance, InheritanceStrategy, MisplacedFamilyFact};
use super::identity::{EntityIdentity, Name, column_override};
use super::issue::ModelLocation;
use super::relationship::{Cardinality, NullPlacement, SortDirection};
use super::temporal::{TemporalDimension, Temporality};
use super::value_object::ValueObjectAttributeDeclaration;
use crate::NeutralType;

pub(crate) use stage::Candidate;
use stage::{Accepted, Stage};

/// The formation stages a cursor reads. The module is private, so no other
/// crate names a stage or adds one.
mod stage {
    pub trait Stage: Copy + std::fmt::Debug {}

    /// The stage of a model formation has accepted.
    #[derive(Debug, Clone, Copy)]
    pub enum Accepted {}

    /// The stage of a resolved model formation has not judged yet.
    #[derive(Debug, Clone, Copy)]
    pub(crate) enum Candidate {}

    impl Stage for Accepted {}
    impl Stage for Candidate {}
}

/// An entity of a model, by default one formation has accepted.
#[derive(Debug, Clone, Copy)]
pub struct EntityMetadata<'m, S: Stage = Accepted> {
    model: &'m Model,
    id: EntityId,
    stage: PhantomData<S>,
}

/// An entity's position in its inheritance family, as its own declaration
/// states it. The variant is the role.
#[derive(Debug, Clone, Copy)]
pub enum InheritanceMetadata<'m, S: Stage = Accepted> {
    Root(&'m InheritanceStrategy),
    AbstractSubtype {
        parent: EntityMetadata<'m, S>,
    },
    ConcreteSubtype {
        parent: EntityMetadata<'m, S>,
        tag_value: Option<&'m str>,
    },
}

impl<'m, S: Stage> InheritanceMetadata<'m, S> {
    /// The parent a subtype names; a root has none.
    #[must_use]
    pub fn parent(&self) -> Option<EntityMetadata<'m, S>> {
        match self {
            Self::Root(_) => None,
            Self::AbstractSubtype { parent } | Self::ConcreteSubtype { parent, .. } => {
                Some(*parent)
            }
        }
    }
}

/// A relationship of a model, as its declaring entity states it.
#[derive(Debug, Clone, Copy)]
pub struct RelationshipMetadata<'m, S: Stage = Accepted> {
    model: &'m Model,
    id: RelationshipId,
    stage: PhantomData<S>,
}

/// What a relationship declares: a join of its own, or the reverse of the
/// defining relationship it names.
#[derive(Debug, Clone, Copy)]
pub enum RelationshipKind<'m, S: Stage = Accepted> {
    Defining {
        cardinality: Cardinality,
        join: JoinMetadata<'m, S>,
        /// Whether the relationship's entity owns the entities it reaches.
        dependent: bool,
    },
    Reverse {
        reverse_of: RelationshipMetadata<'m, S>,
    },
}

/// The join a defining relationship declares, from an attribute its entity
/// has to an attribute the target entity has.
#[derive(Debug, Clone, Copy)]
pub struct JoinMetadata<'m, S: Stage = Accepted> {
    model: &'m Model,
    entity: EntityId,
    join: &'m JoinData,
    stage: PhantomData<S>,
}

/// One ordering term of a relationship: an attribute of the entities it
/// reaches, and how it sorts.
#[derive(Debug, Clone, Copy)]
pub struct RelationshipOrderMetadata<'m> {
    model: &'m Model,
    order: &'m OrderData,
}

/// An attribute of a model.
#[derive(Debug, Clone, Copy)]
pub struct AttributeMetadata<'m> {
    model: &'m Model,
    id: AttributeId,
}

/// A value object an entity's own declaration holds, stored in one
/// structured column.
#[derive(Debug, Clone, Copy)]
pub struct ValueObjectMetadata<'m> {
    model: &'m Model,
    id: ValueObjectId,
}

/// A value object another value object holds, inside its ancestor's column,
/// at its path of occurrence names from the entity.
#[derive(Debug, Clone)]
pub struct NestedValueObjectMetadata<'m> {
    model: &'m Model,
    entity: EntityId,
    path: Vec<&'m Name>,
    nested: &'m NestedData,
}

/// A scalar member of a value object occurrence.
#[derive(Debug, Clone)]
pub struct ValueObjectAttributeMetadata<'m> {
    entity: &'m EntityIdentity,
    path: Vec<&'m Name>,
    attribute: &'m ValueObjectAttributeDeclaration,
}

/// An As-Of Axis of an entity.
#[derive(Debug, Clone, Copy)]
pub struct AsOfAxisMetadata<'m> {
    model: &'m Model,
    axis: &'m AsOfAxisData,
}

/// An index of a model.
#[derive(Debug, Clone, Copy)]
pub struct IndexMetadata<'m> {
    model: &'m Model,
    index: &'m IndexData,
}

fn entities<S: Stage>(model: &Model) -> impl ExactSizeIterator<Item = EntityMetadata<'_, S>> {
    (0..model.entities.len()).map(move |position| EntityMetadata {
        model,
        id: EntityId(position),
        stage: PhantomData,
    })
}

impl DomainModel {
    /// The entities in canonical order: by namespace, then name.
    pub fn entities(&self) -> impl ExactSizeIterator<Item = EntityMetadata<'_>> {
        entities(self.model())
    }

    #[must_use]
    pub fn entity(&self, identity: &EntityIdentity) -> Option<EntityMetadata<'_>> {
        let model = self.model();
        model.by_identity.get(identity).map(|&id| EntityMetadata {
            model,
            id,
            stage: PhantomData,
        })
    }
}

impl CandidateDomainModel {
    /// The entities in canonical order, as a Rule Set reads them.
    pub(crate) fn entities(&self) -> impl ExactSizeIterator<Item = EntityMetadata<'_, Candidate>> {
        entities(self.model())
    }
}

impl<'m, S: Stage> EntityMetadata<'m, S> {
    fn data(&self) -> &'m EntityData {
        self.model.entity(self.id)
    }

    fn attribute_metadata(&self, id: AttributeId) -> AttributeMetadata<'m> {
        AttributeMetadata {
            model: self.model,
            id,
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

    /// The entity's Persistence Mode: its family root's.
    #[must_use]
    pub fn persistence(&self) -> PersistenceMode {
        self.data().persistence
    }

    /// The Persistence Mode the entity's own declaration states, if any.
    #[must_use]
    pub fn declared_persistence(&self) -> Option<PersistenceMode> {
        self.data().declared_persistence
    }

    /// The entity's temporality: its family root's.
    #[must_use]
    pub fn temporality(&self) -> Temporality {
        self.data().temporality
    }

    /// The temporality the entity's own declaration states, if any.
    #[must_use]
    pub fn declared_temporality(&self) -> Option<Temporality> {
        self.data().declared_temporality
    }

    /// The entity's position in its inheritance family, if it has one.
    #[must_use]
    pub fn inheritance(&self) -> Option<InheritanceMetadata<'m, S>> {
        let model = self.model;
        let cursor = |id| EntityMetadata {
            model,
            id,
            stage: PhantomData,
        };
        self.data()
            .declared_inheritance
            .as_ref()
            .map(|inheritance| match inheritance {
                Inheritance::Root(strategy) => InheritanceMetadata::Root(strategy),
                Inheritance::AbstractSubtype { parent } => InheritanceMetadata::AbstractSubtype {
                    parent: cursor(*parent),
                },
                Inheritance::ConcreteSubtype { parent, tag_value } => {
                    InheritanceMetadata::ConcreteSubtype {
                        parent: cursor(*parent),
                        tag_value: tag_value.as_deref(),
                    }
                }
            })
    }

    /// The family facts the entity's declaration states where the closed
    /// inheritance shape has no place for them.
    pub(crate) fn misplaced_family_facts(&self) -> &'m [MisplacedFamilyFact] {
        &self.data().misplaced
    }

    /// Every attribute the entity has: its ancestors' first, root first, and
    /// each declaring entity's in declaration order, the endpoints of that
    /// entity's As-Of Axes after its authored attributes.
    pub fn attributes(&self) -> impl Iterator<Item = AttributeMetadata<'m>> + use<'m, S> {
        let model = self.model;
        self.data()
            .attributes
            .iter()
            .map(move |&id| AttributeMetadata { model, id })
    }

    /// The attributes the entity's own declaration holds, the endpoints its
    /// temporality derives included.
    pub fn declared_attributes(&self) -> impl Iterator<Item = AttributeMetadata<'m>> + use<'m, S> {
        self.declared_range(0..self.data().declared_attributes.len())
    }

    /// The attributes the entity's declaration authored: its declared
    /// attributes less the endpoints its temporality derives.
    pub fn authored_attributes(&self) -> impl Iterator<Item = AttributeMetadata<'m>> + use<'m, S> {
        self.declared_range(0..self.data().authored_attributes)
    }

    fn declared_range(
        &self,
        positions: std::ops::Range<usize>,
    ) -> impl Iterator<Item = AttributeMetadata<'m>> + use<'m, S> {
        let (model, entity) = (self.model, self.id);
        positions.map(move |position| AttributeMetadata {
            model,
            id: AttributeId { entity, position },
        })
    }

    /// The attribute of this name the entity has, its own or inherited.
    #[must_use]
    pub fn attribute(&self, name: &str) -> Option<AttributeMetadata<'m>> {
        self.data()
            .attribute_by_name
            .get(name)
            .map(|&id| self.attribute_metadata(id))
    }

    /// The explicit version attribute the entity has: its family root's.
    #[must_use]
    pub fn version(&self) -> Option<AttributeMetadata<'m>> {
        self.data().version.map(|id| self.attribute_metadata(id))
    }

    /// The entity's As-Of Axes, its family root's, in canonical order.
    pub fn as_of_axes(&self) -> impl Iterator<Item = AsOfAxisMetadata<'m>> + use<'m, S> {
        let model = self.model;
        model
            .entity(self.data().root)
            .declared_as_of_axes
            .iter()
            .map(move |axis| AsOfAxisMetadata { model, axis })
    }

    /// The As-Of Axes the entity's own temporality derives.
    pub fn declared_as_of_axes(&self) -> impl Iterator<Item = AsOfAxisMetadata<'m>> + use<'m, S> {
        let model = self.model;
        self.data()
            .declared_as_of_axes
            .iter()
            .map(move |axis| AsOfAxisMetadata { model, axis })
    }

    #[must_use]
    pub fn as_of_axis(&self, dimension: TemporalDimension) -> Option<AsOfAxisMetadata<'m>> {
        self.as_of_axes().find(|axis| axis.dimension() == dimension)
    }

    /// How the entity's rows are laid out: its family root's layout, columns
    /// when the root declares none.
    #[must_use]
    pub fn layout(&self) -> &'m StorageLayout {
        static COLUMNS: StorageLayout = StorageLayout::Columns;
        self.model
            .entity(self.data().root)
            .declared_layout
            .as_ref()
            .unwrap_or(&COLUMNS)
    }

    /// The layout the entity's own declaration states, if any.
    #[must_use]
    pub fn declared_layout(&self) -> Option<&'m StorageLayout> {
        self.data().declared_layout.as_ref()
    }

    /// Every relationship the entity has: its ancestors' first, root first,
    /// and each declaring entity's in declaration order.
    pub fn relationships(&self) -> impl Iterator<Item = RelationshipMetadata<'m, S>> + use<'m, S> {
        let model = self.model;
        self.data()
            .relationships
            .iter()
            .map(move |&id| RelationshipMetadata::at(model, id))
    }

    /// The relationships the entity's own declaration holds.
    pub fn declared_relationships(
        &self,
    ) -> impl Iterator<Item = RelationshipMetadata<'m, S>> + use<'m, S> {
        let (model, entity) = (self.model, self.id);
        (0..self.data().declared_relationships.len()).map(move |position| {
            RelationshipMetadata::at(model, RelationshipId { entity, position })
        })
    }

    /// The relationship of this name the entity has, its own or inherited.
    #[must_use]
    pub fn relationship(&self, name: &str) -> Option<RelationshipMetadata<'m, S>> {
        self.data()
            .relationship_by_name
            .get(name)
            .map(|&id| RelationshipMetadata::at(self.model, id))
    }

    /// Every value object occurrence the entity has: its ancestors' first,
    /// root first, and each declaring entity's in declaration order.
    pub fn value_objects(&self) -> impl Iterator<Item = ValueObjectMetadata<'m>> + use<'m, S> {
        let model = self.model;
        self.data()
            .value_objects
            .iter()
            .map(move |&id| ValueObjectMetadata { model, id })
    }

    /// The value object occurrences the entity's own declaration holds.
    pub fn declared_value_objects(
        &self,
    ) -> impl Iterator<Item = ValueObjectMetadata<'m>> + use<'m, S> {
        let (model, entity) = (self.model, self.id);
        (0..self.data().declared_value_objects.len()).map(move |position| ValueObjectMetadata {
            model,
            id: ValueObjectId { entity, position },
        })
    }

    /// The value object occurrence of this name the entity has, its own or
    /// inherited.
    #[must_use]
    pub fn value_object(&self, name: &str) -> Option<ValueObjectMetadata<'m>> {
        let model = self.model;
        self.data()
            .value_object_by_name
            .get(name)
            .map(|&id| ValueObjectMetadata { model, id })
    }

    /// The derived primary-key index first, then the authored indices.
    pub fn indices(&self) -> impl Iterator<Item = IndexMetadata<'m>> + use<'m, S> {
        let model = self.model;
        self.data()
            .indices
            .iter()
            .map(move |index| IndexMetadata { model, index })
    }

    /// The indices the entity's declaration authored.
    pub fn authored_indices(&self) -> impl Iterator<Item = IndexMetadata<'m>> + use<'m, S> {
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

    pub(crate) fn location(&self) -> ModelLocation {
        ModelLocation::Entity(self.identity().clone())
    }

    pub(crate) fn is(&self, other: &EntityMetadata<'m, S>) -> bool {
        self.id == other.id
    }
}

fn cursor<S: Stage>(model: &Model, id: EntityId) -> EntityMetadata<'_, S> {
    EntityMetadata {
        model,
        id,
        stage: PhantomData,
    }
}

impl<'m, S: Stage> RelationshipMetadata<'m, S> {
    fn at(model: &'m Model, id: RelationshipId) -> Self {
        Self {
            model,
            id,
            stage: PhantomData,
        }
    }

    fn data(&self) -> &'m RelationshipData {
        self.model.relationship(self.id)
    }

    #[must_use]
    pub fn name(&self) -> &'m str {
        &self.data().name
    }

    /// The entity that declares the relationship, which an inherited
    /// relationship keeps: with [`name`](Self::name), its identity.
    #[must_use]
    pub fn entity(&self) -> EntityMetadata<'m, S> {
        cursor(self.model, self.id.entity)
    }

    /// The entity the relationship reaches: a defining relationship's join
    /// target, and the entity that declares a reverse relationship's peer.
    #[must_use]
    pub fn target(&self) -> EntityMetadata<'m, S> {
        match &self.data().form {
            RelationshipForm::Defining { join, .. } => cursor(self.model, join.target_entity),
            RelationshipForm::Reverse { reverse_of } => cursor(self.model, reverse_of.entity),
        }
    }

    #[must_use]
    pub fn kind(&self) -> RelationshipKind<'m, S> {
        match &self.data().form {
            RelationshipForm::Defining {
                cardinality,
                join,
                dependent,
            } => RelationshipKind::Defining {
                cardinality: *cardinality,
                join: JoinMetadata {
                    model: self.model,
                    entity: self.id.entity,
                    join,
                    stage: PhantomData,
                },
                dependent: *dependent,
            },
            RelationshipForm::Reverse { reverse_of } => RelationshipKind::Reverse {
                reverse_of: Self::at(self.model, *reverse_of),
            },
        }
    }

    /// The ordering terms, each over an attribute the target entity has.
    pub fn order_by(&self) -> impl Iterator<Item = RelationshipOrderMetadata<'m>> + use<'m, S> {
        let model = self.model;
        self.data()
            .order_by
            .iter()
            .map(move |order| RelationshipOrderMetadata { model, order })
    }

    pub(crate) fn location(&self) -> ModelLocation {
        ModelLocation::Relationship(self.entity().identity().clone(), self.data().name.clone())
    }

    pub(crate) fn id(&self) -> RelationshipId {
        self.id
    }
}

impl<'m, S: Stage> JoinMetadata<'m, S> {
    /// The entity the join reaches.
    #[must_use]
    pub fn target_entity(&self) -> EntityMetadata<'m, S> {
        cursor(self.model, self.join.target_entity)
    }

    /// The target attribute, which the target entity declares or inherits.
    #[must_use]
    pub fn target(&self) -> AttributeMetadata<'m> {
        AttributeMetadata {
            model: self.model,
            id: self.join.target,
        }
    }

    /// The source attribute's name, whether or not the declaring entity has
    /// an attribute of that name.
    pub(crate) fn source_name(&self) -> &'m str {
        match &self.join.source {
            JoinSource::Attribute(id) => &self.model.attribute(*id).name,
            JoinSource::Unresolved(name) => name,
        }
    }

    /// Where the source is addressed: at the declaring entity, whichever
    /// ancestor declares the attribute.
    pub(crate) fn source_location(&self) -> ModelLocation {
        ModelLocation::Attribute(
            self.model.entity(self.entity).identity.clone(),
            self.source_name().to_owned().into(),
        )
    }

    /// Where the target is addressed: at the entity the join names.
    pub(crate) fn target_location(&self) -> ModelLocation {
        ModelLocation::Attribute(
            self.target_entity().identity().clone(),
            self.target().name().to_owned().into(),
        )
    }
}

impl<'m, S: Stage> JoinMetadata<'m, S> {
    fn resolved_source(&self) -> Option<AttributeMetadata<'m>> {
        match &self.join.source {
            JoinSource::Attribute(id) => Some(AttributeMetadata {
                model: self.model,
                id: *id,
            }),
            JoinSource::Unresolved(_) => None,
        }
    }
}

impl<'m> JoinMetadata<'m, Candidate> {
    /// The source attribute, which a candidate's declaring entity may lack.
    pub(crate) fn source(&self) -> Option<AttributeMetadata<'m>> {
        self.resolved_source()
    }
}

impl<'m> JoinMetadata<'m, Accepted> {
    /// The source attribute, which the declaring entity declares or
    /// inherits.
    #[must_use]
    #[expect(
        clippy::missing_panics_doc,
        reason = "formation accepts only a join whose source its entity has"
    )]
    pub fn source(&self) -> AttributeMetadata<'m> {
        #[expect(
            clippy::expect_used,
            reason = "formation accepts only a join whose source its entity has"
        )]
        self.resolved_source()
            .expect("an accepted join's source is an attribute of its entity")
    }
}

impl<'m> RelationshipOrderMetadata<'m> {
    /// The attribute the term sorts by.
    #[must_use]
    pub fn attribute(&self) -> AttributeMetadata<'m> {
        AttributeMetadata {
            model: self.model,
            id: self.order.attribute,
        }
    }

    #[must_use]
    pub fn direction(&self) -> SortDirection {
        self.order.direction
    }

    #[must_use]
    pub fn nulls(&self) -> NullPlacement {
        self.order.nulls
    }
}

impl<'m> EntityMetadata<'m, Accepted> {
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
}

impl<'m> AttributeMetadata<'m> {
    fn declaration(&self) -> &'m AttributeDeclaration {
        self.model.attribute(self.id)
    }

    #[must_use]
    pub fn name(&self) -> &'m str {
        &self.declaration().name
    }

    /// The entity that declares the attribute, which an inherited attribute
    /// keeps: with [`name`](Self::name), the attribute's identity.
    #[must_use]
    pub fn entity(&self) -> &'m EntityIdentity {
        &self.model.entity(self.id.entity).identity
    }

    #[must_use]
    pub fn neutral_type(&self) -> NeutralType {
        self.declaration().neutral_type
    }

    #[must_use]
    pub fn column(&self) -> &'m str {
        &self.declaration().column
    }

    /// The column, when it is not the one the attribute's name defaults to.
    #[must_use]
    pub fn column_override(&self) -> Option<&'m str> {
        column_override(self.name(), self.column())
    }

    #[must_use]
    pub fn is_primary_key(&self) -> bool {
        self.declaration().primary_key.is_some()
    }

    /// How the attribute's values are allocated, if it is the primary key.
    #[must_use]
    pub fn key_generation(&self) -> Option<&'m PrimaryKeyGeneration> {
        self.declaration().primary_key.as_ref()
    }

    /// The key sequence that allocates the attribute's values, if any.
    #[must_use]
    pub fn key_sequence(&self) -> Option<&'m KeySequence> {
        match self.key_generation() {
            Some(PrimaryKeyGeneration::KeySequence(sequence)) => Some(sequence),
            Some(PrimaryKeyGeneration::ApplicationAssigned) | None => None,
        }
    }

    #[must_use]
    pub fn nullable(&self) -> bool {
        self.declaration().nullable
    }

    #[must_use]
    pub fn read_only(&self) -> bool {
        self.declaration().read_only
    }

    #[must_use]
    pub fn max_length(&self) -> Option<u32> {
        self.declaration().max_length
    }

    /// Whether the attribute is its entity's explicit version.
    #[must_use]
    pub fn optimistic_locking(&self) -> bool {
        self.declaration().optimistic_locking
    }

    #[must_use]
    pub fn multiplicity(&self) -> Multiplicity {
        self.declaration().multiplicity
    }

    /// Whether the framework, never the caller, supplies the attribute's
    /// value: an explicit version, or an endpoint of an As-Of Axis.
    #[must_use]
    pub fn framework_owned(&self) -> bool {
        self.optimistic_locking()
            || self.id.position >= self.model.entity(self.id.entity).authored_attributes
    }

    pub(crate) fn location(&self) -> ModelLocation {
        ModelLocation::Attribute(self.entity().clone(), self.declaration().name.clone())
    }

    pub(crate) fn id(&self) -> AttributeId {
        self.id
    }
}

impl<'m> AsOfAxisMetadata<'m> {
    #[must_use]
    pub fn dimension(&self) -> TemporalDimension {
        self.axis.dimension
    }

    #[must_use]
    pub fn start(&self) -> AttributeMetadata<'m> {
        AttributeMetadata {
            model: self.model,
            id: self.axis.start,
        }
    }

    #[must_use]
    pub fn end(&self) -> AttributeMetadata<'m> {
        AttributeMetadata {
            model: self.model,
            id: self.axis.end,
        }
    }
}

impl<'m> IndexMetadata<'m> {
    #[must_use]
    pub fn name(&self) -> &'m str {
        &self.index.name
    }

    /// The index's components, in order.
    pub fn attributes(&self) -> impl Iterator<Item = AttributeMetadata<'m>> + use<'m> {
        let model = self.model;
        self.index
            .attributes
            .iter()
            .map(move |&id| AttributeMetadata { model, id })
    }

    #[must_use]
    pub fn unique(&self) -> bool {
        self.index.unique
    }
}

/// What any occurrence holds through its shape, at its path.
struct Occurrence<'m> {
    model: &'m Model,
    entity: EntityId,
    path: Vec<&'m Name>,
    shape: ShapeId,
}

impl<'m> Occurrence<'m> {
    fn shape(&self) -> &'m ShapeData {
        self.model.shape(self.shape)
    }

    fn attribute_at(
        &self,
        attribute: &'m ValueObjectAttributeDeclaration,
    ) -> ValueObjectAttributeMetadata<'m> {
        ValueObjectAttributeMetadata {
            entity: &self.model.entity(self.entity).identity,
            path: self.path.clone(),
            attribute,
        }
    }

    fn nested_at(&self, nested: &'m NestedData) -> NestedValueObjectMetadata<'m> {
        NestedValueObjectMetadata {
            model: self.model,
            entity: self.entity,
            path: self.path.iter().copied().chain([&nested.name]).collect(),
            nested,
        }
    }

    fn attributes(self) -> impl Iterator<Item = ValueObjectAttributeMetadata<'m>> {
        let shape = self.shape();
        shape
            .attributes
            .iter()
            .map(move |attribute| self.attribute_at(attribute))
    }

    fn value_objects(self) -> impl Iterator<Item = NestedValueObjectMetadata<'m>> {
        let shape = self.shape();
        shape
            .nested
            .iter()
            .map(move |nested| self.nested_at(nested))
    }

    fn attribute(&self, name: &str) -> Option<ValueObjectAttributeMetadata<'m>> {
        let shape = self.shape();
        shape
            .attribute_by_name
            .get(name)
            .map(|&position| self.attribute_at(&shape.attributes[position]))
    }

    fn value_object(&self, name: &str) -> Option<NestedValueObjectMetadata<'m>> {
        let shape = self.shape();
        shape
            .nested_by_name
            .get(name)
            .map(|&position| self.nested_at(&shape.nested[position]))
    }

    fn location(&self) -> ModelLocation {
        ModelLocation::ValueObject(
            self.model.entity(self.entity).identity.clone(),
            self.path.iter().map(|&name| name.clone()).collect(),
        )
    }
}

impl<'m> ValueObjectMetadata<'m> {
    fn data(&self) -> &'m OccurrenceData {
        self.model.value_object(self.id)
    }

    fn occurrence(&self) -> Occurrence<'m> {
        let data = self.data();
        Occurrence {
            model: self.model,
            entity: self.id.entity,
            path: vec![&data.name],
            shape: data.shape,
        }
    }

    #[must_use]
    pub fn name(&self) -> &'m str {
        &self.data().name
    }

    /// The entity that declares the occurrence, which an inherited one
    /// keeps: with [`name`](Self::name), its identity.
    #[must_use]
    pub fn entity(&self) -> &'m EntityIdentity {
        &self.model.entity(self.id.entity).identity
    }

    /// The column the occurrence declares: its override, or its name's
    /// default. Under a `Document` layout the occurrence resides in the
    /// layout's structured column instead.
    #[must_use]
    pub fn column(&self) -> &'m str {
        &self.data().column
    }

    /// The column, when it is not the one the occurrence's name defaults to.
    #[must_use]
    pub fn column_override(&self) -> Option<&'m str> {
        column_override(self.name(), self.column())
    }

    #[must_use]
    pub fn multiplicity(&self) -> Multiplicity {
        self.data().multiplicity
    }

    #[must_use]
    pub fn nullable(&self) -> bool {
        self.data().nullable
    }

    /// The value object's scalar attributes, in declaration order.
    pub fn attributes(&self) -> impl Iterator<Item = ValueObjectAttributeMetadata<'m>> + use<'m> {
        self.occurrence().attributes()
    }

    /// The value objects nested one level inside, in declaration order.
    pub fn value_objects(&self) -> impl Iterator<Item = NestedValueObjectMetadata<'m>> + use<'m> {
        self.occurrence().value_objects()
    }

    #[must_use]
    pub fn attribute(&self, name: &str) -> Option<ValueObjectAttributeMetadata<'m>> {
        self.occurrence().attribute(name)
    }

    #[must_use]
    pub fn value_object(&self, name: &str) -> Option<NestedValueObjectMetadata<'m>> {
        self.occurrence().value_object(name)
    }

    pub(crate) fn location(&self) -> ModelLocation {
        self.occurrence().location()
    }

    pub(crate) fn id(&self) -> ValueObjectId {
        self.id
    }

    pub(crate) fn shape(&self) -> ShapeId {
        self.data().shape
    }
}

impl<'m> NestedValueObjectMetadata<'m> {
    fn occurrence(&self) -> Occurrence<'m> {
        Occurrence {
            model: self.model,
            entity: self.entity,
            path: self.path.clone(),
            shape: self.nested.shape,
        }
    }

    #[must_use]
    pub fn name(&self) -> &'m str {
        &self.nested.name
    }

    /// The names of the occurrences from the entity down to this one: with
    /// [`entity`](Self::entity), its identity.
    pub fn path(&self) -> impl Iterator<Item = &'m str> + use<'m> {
        self.path.clone().into_iter().map(AsRef::as_ref)
    }

    /// The entity that declares the top-level occurrence enclosing this one.
    #[must_use]
    pub fn entity(&self) -> &'m EntityIdentity {
        &self.model.entity(self.entity).identity
    }

    #[must_use]
    pub fn multiplicity(&self) -> Multiplicity {
        self.nested.multiplicity
    }

    #[must_use]
    pub fn nullable(&self) -> bool {
        self.nested.nullable
    }

    /// The value object's scalar attributes, in declaration order.
    pub fn attributes(&self) -> impl Iterator<Item = ValueObjectAttributeMetadata<'m>> + use<'m> {
        self.occurrence().attributes()
    }

    /// The value objects nested one level inside, in declaration order.
    pub fn value_objects(&self) -> impl Iterator<Item = NestedValueObjectMetadata<'m>> + use<'m> {
        self.occurrence().value_objects()
    }

    #[must_use]
    pub fn attribute(&self, name: &str) -> Option<ValueObjectAttributeMetadata<'m>> {
        self.occurrence().attribute(name)
    }

    #[must_use]
    pub fn value_object(&self, name: &str) -> Option<NestedValueObjectMetadata<'m>> {
        self.occurrence().value_object(name)
    }

    pub(crate) fn location(&self) -> ModelLocation {
        self.occurrence().location()
    }

    pub(crate) fn shape(&self) -> ShapeId {
        self.nested.shape
    }
}

impl<'m> ValueObjectAttributeMetadata<'m> {
    #[must_use]
    pub fn name(&self) -> &'m str {
        &self.attribute.name
    }

    /// The names of the occurrences from the entity down to the one that
    /// holds the attribute.
    pub fn path(&self) -> impl Iterator<Item = &'m str> + use<'m> {
        self.path.clone().into_iter().map(AsRef::as_ref)
    }

    /// The entity that declares the top-level occurrence holding the
    /// attribute.
    #[must_use]
    pub fn entity(&self) -> &'m EntityIdentity {
        self.entity
    }

    #[must_use]
    pub fn neutral_type(&self) -> NeutralType {
        self.attribute.neutral_type
    }

    #[must_use]
    pub fn nullable(&self) -> bool {
        self.attribute.nullable
    }

    #[must_use]
    pub fn multiplicity(&self) -> Multiplicity {
        self.attribute.multiplicity
    }
}
