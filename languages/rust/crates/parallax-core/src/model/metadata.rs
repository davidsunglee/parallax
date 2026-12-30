//! The cursors every reader of a model uses: the Rule Sets, export, the drift
//! check and applications alike.

use super::declaration::{
    AttributeDeclaration, KeySequence, Multiplicity, PersistenceMode, PrimaryKeyGeneration,
    StorageLayout,
};
use super::domain_model::{
    AsOfAxisData, AttributeId, CandidateDomainModel, DomainModel, EntityData, EntityId, IndexData,
    JoinData, JoinSource, ModelData, NestedValueObjectData, RelationshipData, RelationshipForm,
    RelationshipId, RelationshipOrderData, ShapeData, ShapeId, ValueObjectData, ValueObjectId,
};
use super::family::{Inheritance, InheritanceStrategy, MisplacedFamilyFact};
use super::identity::{EntityIdentity, Name, column_override};
use super::issue::ModelElement;
use super::relationship::{NullPlacement, RelationshipCardinality, SortDirection};
use super::temporal::{TemporalDimension, Temporality};
use super::value_object::ValueObjectAttributeDeclaration;
use crate::value::NeutralType;

use stage::Stage;
pub(crate) use stage::{Accepted, Candidate};

/// The formation stages a cursor reads. The module is private, so no other
/// crate names a stage or adds one.
mod stage {
    /// A stage, and what a cursor of that stage reads beside the model: an
    /// accepted model's facets, which a candidate has not compiled.
    pub trait Stage: Copy + std::fmt::Debug {
        type Facets<'m>: Copy + std::fmt::Debug;
    }

    /// The stage of a model formation has accepted.
    #[derive(Debug, Clone, Copy)]
    pub enum Accepted {}

    /// The stage of a resolved model formation has not judged yet.
    #[derive(Debug, Clone, Copy)]
    pub(crate) enum Candidate {}

    impl Stage for Accepted {
        type Facets<'m> = &'m crate::facets::Facets;
    }

    impl Stage for Candidate {
        type Facets<'m> = ();
    }
}

/// A field's position in its entity: its attribute's place in
/// [`EntityMetadata::attributes`], or for a value object occurrence its
/// place in [`EntityMetadata::value_objects`] after every attribute.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FieldPosition(usize);

impl FieldPosition {
    #[must_use]
    pub fn new(position: usize) -> Self {
        Self(position)
    }

    #[must_use]
    pub fn index(self) -> usize {
        self.0
    }
}

/// An entity of a model, by default one formation has accepted.
#[derive(Debug, Clone, Copy)]
pub struct EntityMetadata<'m, S: Stage = Accepted> {
    model: &'m ModelData,
    id: EntityId,
    facets: S::Facets<'m>,
}

/// An entity of a model formation has not judged yet.
pub(crate) type CandidateEntity<'m> = EntityMetadata<'m, Candidate>;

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
    model: &'m ModelData,
    id: RelationshipId,
    facets: S::Facets<'m>,
}

/// What a relationship declares: a join of its own, or the reverse of the
/// defining relationship it names.
#[derive(Debug, Clone, Copy)]
pub enum RelationshipKind<'m, S: Stage = Accepted> {
    Defining {
        cardinality: RelationshipCardinality,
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
    model: &'m ModelData,
    entity: EntityId,
    join: &'m JoinData,
    facets: S::Facets<'m>,
}

/// One ordering term of a relationship: an attribute of the entities it
/// reaches, and how it sorts.
#[derive(Debug, Clone, Copy)]
pub struct RelationshipOrderMetadata<'m> {
    model: &'m ModelData,
    order: &'m RelationshipOrderData,
}

/// An attribute of a model.
#[derive(Debug, Clone, Copy)]
pub struct AttributeMetadata<'m> {
    model: &'m ModelData,
    id: AttributeId,
}

/// A value object an entity's own declaration holds, stored in one
/// structured column.
#[derive(Debug, Clone, Copy)]
pub struct ValueObjectMetadata<'m> {
    model: &'m ModelData,
    id: ValueObjectId,
}

/// A value object another value object holds, inside its ancestor's column,
/// at its path of occurrence names from the entity.
#[derive(Debug, Clone)]
pub struct NestedValueObjectMetadata<'m> {
    model: &'m ModelData,
    entity: EntityId,
    path: Vec<&'m Name>,
    nested: &'m NestedValueObjectData,
}

/// A scalar field of a value object occurrence.
#[derive(Debug, Clone)]
pub struct ValueObjectAttributeMetadata<'m> {
    entity: &'m EntityIdentity,
    path: Vec<&'m Name>,
    attribute: &'m ValueObjectAttributeDeclaration,
}

/// One field of an entity's rows: a scalar attribute or a value object
/// occurrence.
#[derive(Debug, Clone, Copy)]
pub enum FieldMetadata<'m> {
    Attribute(AttributeMetadata<'m>),
    ValueObject(ValueObjectMetadata<'m>),
}

impl<'m> FieldMetadata<'m> {
    #[must_use]
    pub fn name(&self) -> &'m str {
        match self {
            Self::Attribute(attribute) => attribute.name(),
            Self::ValueObject(value_object) => value_object.name(),
        }
    }

    /// The attribute the field is; none for a value object occurrence.
    #[must_use]
    pub fn attribute(&self) -> Option<AttributeMetadata<'m>> {
        match self {
            Self::Attribute(attribute) => Some(*attribute),
            Self::ValueObject(_) => None,
        }
    }

    /// Whether the field belongs to the completed writable state a
    /// replacement states: a value object occurrence, the primary key, or an
    /// attribute that is neither read-only nor framework-owned.
    #[must_use]
    pub fn in_writable_state(&self) -> bool {
        self.attribute().is_none_or(|attribute| {
            attribute.is_primary_key() || !(attribute.read_only() || attribute.framework_owned())
        })
    }
}

/// An As-Of Axis of an entity.
#[derive(Debug, Clone, Copy)]
pub struct AsOfAxisMetadata<'m> {
    model: &'m ModelData,
    axis: &'m AsOfAxisData,
}

/// An index of a model.
#[derive(Debug, Clone, Copy)]
pub struct IndexMetadata<'m> {
    model: &'m ModelData,
    index: &'m IndexData,
}

fn entities<'m, S: Stage>(
    model: &'m ModelData,
    facets: S::Facets<'m>,
) -> impl ExactSizeIterator<Item = EntityMetadata<'m, S>> {
    (0..model.entities.len()).map(move |position| cursor(model, EntityId(position), facets))
}

impl DomainModel {
    /// The entities in canonical order: by namespace, then name.
    pub fn entities(&self) -> impl ExactSizeIterator<Item = EntityMetadata<'_>> {
        entities(self.model(), self.facets())
    }

    #[must_use]
    pub fn entity(&self, identity: &EntityIdentity) -> Option<EntityMetadata<'_>> {
        let model = self.model();
        model
            .by_identity
            .get(identity)
            .map(|&id| cursor(model, id, self.facets()))
    }

    /// The entity `id` names, which an entity of this model answered.
    #[must_use]
    pub fn entity_by_id(&self, id: EntityId) -> EntityMetadata<'_> {
        cursor(self.model(), id, self.facets())
    }

    /// The entity a reference names: the one whose canonical name it is,
    /// `<namespace>.<Entity>` or for an entity of no namespace `<Entity>`,
    /// and otherwise, bare, the one entity of that local name in any
    /// namespace.
    pub(crate) fn lookup_entity(&self, name: &str) -> EntityLookup<'_> {
        lookup_entity(self.model(), self.facets(), name)
    }
}

fn lookup_entity<'m, S: Stage>(
    model: &'m ModelData,
    facets: S::Facets<'m>,
    name: &str,
) -> EntityLookup<'m, S> {
    if let Some(&id) = model.by_identity.get(&EntityIdentity::parse(name)) {
        return EntityLookup::Found(cursor(model, id, facets));
    }
    let mut named = entities(model, facets).filter(|entity| entity.identity().name() == name);
    match (named.next(), named.next()) {
        (None, _) => EntityLookup::Unknown,
        (Some(entity), None) => EntityLookup::Found(entity),
        (Some(_), Some(_)) => EntityLookup::Ambiguous,
    }
}

/// What a model holds under the entity name a reference gives.
pub(crate) enum EntityLookup<'m, S: Stage = Accepted> {
    Found(EntityMetadata<'m, S>),
    /// A bare local name that entities of several namespaces share, and no
    /// entity without one has.
    Ambiguous,
    Unknown,
}

impl CandidateDomainModel {
    /// The entities in canonical order, as a Rule Set reads them.
    pub(crate) fn entities(&self) -> impl ExactSizeIterator<Item = CandidateEntity<'_>> {
        entities(self.model(), ())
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
        let (model, facets) = (self.model, self.facets);
        let cursor = |id| cursor(model, id, facets);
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

    /// The entity a reference names in this entity's model, as
    /// [`DomainModel`] resolves one.
    pub(crate) fn lookup_entity(&self, name: &str) -> EntityLookup<'m, S> {
        lookup_entity(self.model, self.facets, name)
    }

    /// The position among [`attributes`](Self::attributes) of the attribute
    /// of this name: its declaring entity's attributes start with its
    /// ancestors', and the entity's own start with the declaring entity's.
    pub(crate) fn field_named(&self, name: &str) -> Option<FieldPosition> {
        let id = *self.data().attribute_by_name.get(name)?;
        let declaring = self.model.entity(id.entity);
        Some(FieldPosition::new(
            declaring.attributes.len() - declaring.declared_attributes.len() + id.position,
        ))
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

    /// Whether `attribute` is the end of one of the entity's As-Of Axes,
    /// which a cell holds as a bound rather than a value.
    #[must_use]
    pub fn ends_as_of_axis(&self, attribute: AttributeMetadata<'_>) -> bool {
        self.as_of_axes()
            .any(|axis| axis.end().id() == attribute.id())
    }

    /// The policy that stores the entity's rows: its family root's, columns
    /// when the root declares none.
    #[must_use]
    pub fn storage(&self) -> &'m StorageLayout {
        static COLUMNS: StorageLayout = StorageLayout::Columns;
        self.model
            .entity(self.data().root)
            .declared_storage
            .as_ref()
            .unwrap_or(&COLUMNS)
    }

    /// The storage policy the entity's own declaration states, if any.
    #[must_use]
    pub fn declared_storage(&self) -> Option<&'m StorageLayout> {
        self.data().declared_storage.as_ref()
    }

    /// Every relationship the entity has: its ancestors' first, root first,
    /// and each declaring entity's in declaration order.
    pub fn relationships(&self) -> impl Iterator<Item = RelationshipMetadata<'m, S>> + use<'m, S> {
        let (model, facets) = (self.model, self.facets);
        self.data()
            .relationships
            .iter()
            .map(move |&id| RelationshipMetadata::at(model, id, facets))
    }

    /// The relationships the entity's own declaration holds.
    pub fn declared_relationships(
        &self,
    ) -> impl Iterator<Item = RelationshipMetadata<'m, S>> + use<'m, S> {
        let (model, entity, facets) = (self.model, self.id, self.facets);
        (0..self.data().declared_relationships.len()).map(move |position| {
            RelationshipMetadata::at(model, RelationshipId { entity, position }, facets)
        })
    }

    /// The relationship of this name the entity has, its own or inherited.
    #[must_use]
    pub fn relationship(&self, name: &str) -> Option<RelationshipMetadata<'m, S>> {
        self.data()
            .relationship_by_name
            .get(name)
            .map(|&id| RelationshipMetadata::at(self.model, id, self.facets))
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

    /// The derived primary-key index of the family's key, which its root
    /// declares: the key's attributes, then each axis end, the
    /// Transaction-Time end first.
    #[must_use]
    pub fn primary_key_index(&self) -> Option<IndexMetadata<'m>> {
        let model = self.model;
        let root = model.entity(self.data().root);
        root.indices[..root.authored_from]
            .first()
            .map(|index| IndexMetadata { model, index })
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

    pub(crate) fn element(&self) -> ModelElement {
        ModelElement::Entity(self.identity().clone())
    }

    /// The attribute at `field` among [`attributes`](Self::attributes),
    /// a position below their count.
    #[must_use]
    pub fn field(&self, field: FieldPosition) -> AttributeMetadata<'m> {
        self.attribute_metadata(self.data().attributes[field.index()])
    }

    /// How many fields the entity's rows hold: every attribute, then every
    /// value object occurrence.
    #[must_use]
    pub fn field_count(&self) -> usize {
        self.data().attributes.len() + self.data().value_objects.len()
    }

    /// Every field of the entity's rows, in field order: its attributes,
    /// then its value object occurrences.
    pub fn fields(&self) -> impl Iterator<Item = FieldMetadata<'m>> + use<'m, S> {
        self.attributes()
            .map(FieldMetadata::Attribute)
            .chain(self.value_objects().map(FieldMetadata::ValueObject))
    }

    /// The field at `field`, a position below [`field_count`](Self::field_count).
    #[must_use]
    pub fn field_at(&self, field: FieldPosition) -> FieldMetadata<'m> {
        let attributes = self.data().attributes.len();
        match field.index().checked_sub(attributes) {
            None => FieldMetadata::Attribute(self.field(field)),
            Some(index) => FieldMetadata::ValueObject(ValueObjectMetadata {
                model: self.model,
                id: self.data().value_objects[index],
            }),
        }
    }

    /// The attribute at `field`; none where the field is a value object
    /// occurrence.
    #[must_use]
    pub fn attribute_at(&self, field: FieldPosition) -> Option<AttributeMetadata<'m>> {
        (field.index() < self.data().attributes.len()).then(|| self.field(field))
    }

    /// The position of the field of this name the entity has, its own or
    /// inherited: an attribute's, or a value object occurrence's.
    #[must_use]
    pub fn any_field_named(&self, name: &str) -> Option<FieldPosition> {
        self.field_named(name).or_else(|| {
            let id = *self.data().value_object_by_name.get(name)?;
            let declaring = self.model.entity(id.entity);
            let occurrence = declaring.value_objects.len() - declaring.declared_value_objects.len()
                + id.position;
            Some(FieldPosition::new(
                self.data().attributes.len() + occurrence,
            ))
        })
    }

    /// The entity of `id` in this entity's model.
    pub(crate) fn entity_by_id(&self, id: EntityId) -> Self {
        cursor(self.model, id, self.facets)
    }

    pub(crate) fn is(&self, other: &EntityMetadata<'m, S>) -> bool {
        self.id == other.id
    }

    /// The entity's handle in its model, which
    /// [`DomainModel::entity_by_id`] answers with this cursor.
    #[must_use]
    pub fn id(&self) -> EntityId {
        self.id
    }
}

fn cursor<'m, S: Stage>(
    model: &'m ModelData,
    id: EntityId,
    facets: S::Facets<'m>,
) -> EntityMetadata<'m, S> {
    EntityMetadata { model, id, facets }
}

impl<'m, S: Stage> RelationshipMetadata<'m, S> {
    fn at(model: &'m ModelData, id: RelationshipId, facets: S::Facets<'m>) -> Self {
        Self { model, id, facets }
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
        cursor(self.model, self.id.entity, self.facets)
    }

    /// The entity the relationship reaches: a defining relationship's join
    /// target, and the entity that declares a reverse relationship's peer.
    #[must_use]
    pub fn target(&self) -> EntityMetadata<'m, S> {
        match &self.data().form {
            RelationshipForm::Defining { join, .. } => {
                cursor(self.model, join.target_entity, self.facets)
            }
            RelationshipForm::Reverse { reverse_of } => {
                cursor(self.model, reverse_of.entity, self.facets)
            }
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
                    facets: self.facets,
                },
                dependent: *dependent,
            },
            RelationshipForm::Reverse { reverse_of } => RelationshipKind::Reverse {
                reverse_of: Self::at(self.model, *reverse_of, self.facets),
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

    pub(crate) fn element(&self) -> ModelElement {
        ModelElement::Relationship(self.entity().identity().clone(), self.data().name.clone())
    }

    pub(crate) fn id(&self) -> RelationshipId {
        self.id
    }
}

impl<'m, S: Stage> JoinMetadata<'m, S> {
    /// The entity the join reaches.
    #[must_use]
    pub fn target_entity(&self) -> EntityMetadata<'m, S> {
        cursor(self.model, self.join.target_entity, self.facets)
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

    /// The source as an attribute of the declaring entity, whichever ancestor
    /// declares it.
    pub(crate) fn source_element(&self) -> ModelElement {
        ModelElement::Attribute(
            self.model.entity(self.entity).identity.clone(),
            self.source_name().to_owned().into(),
        )
    }

    /// The target as an attribute of the entity the join names.
    pub(crate) fn target_element(&self) -> ModelElement {
        ModelElement::Attribute(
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

impl<'m> RelationshipMetadata<'m, Accepted> {
    pub(crate) fn facets(&self) -> &'m crate::facets::Facets {
        self.facets
    }
}

impl<'m> EntityMetadata<'m, Accepted> {
    pub(crate) fn facets(&self) -> &'m crate::facets::Facets {
        self.facets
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

    /// The positions of the fields that form the entity's primary key, in
    /// key order.
    pub fn key_fields(&self) -> impl Iterator<Item = FieldPosition> + use<'m> {
        self.attributes()
            .enumerate()
            .filter(|(_, attribute)| attribute.is_primary_key())
            .map(|(position, _)| FieldPosition::new(position))
    }

    /// The entity's key, when it declares the key sequence that allocates it.
    #[must_use]
    pub fn sequenced_key(&self) -> Option<SequencedKey<'m>> {
        self.key_fields().find_map(|field| {
            self.field(field)
                .key_sequence()
                .map(|declared| SequencedKey {
                    entity: *self,
                    field,
                    declared,
                })
        })
    }
}

/// An entity's key that declares the key sequence allocating it, which only
/// [`EntityMetadata::sequenced_key`] answers.
#[derive(Debug, Clone, Copy)]
pub struct SequencedKey<'m> {
    entity: EntityMetadata<'m>,
    field: FieldPosition,
    declared: &'m KeySequence,
}

impl<'m> SequencedKey<'m> {
    pub(crate) fn entity(&self) -> EntityMetadata<'m> {
        self.entity
    }

    pub(crate) fn attribute(&self) -> AttributeMetadata<'m> {
        self.entity.field(self.field)
    }

    pub(crate) fn field(&self) -> FieldPosition {
        self.field
    }

    pub(crate) fn declared(&self) -> &'m KeySequence {
        self.declared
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

    pub(crate) fn element(&self) -> ModelElement {
        ModelElement::Attribute(self.entity().clone(), self.declaration().name.clone())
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

/// A value object occurrence at either depth, an entity's own or one nested
/// in another: what it holds through its shape, at its path.
pub(crate) struct Occurrence<'m> {
    model: &'m ModelData,
    entity: EntityId,
    path: Vec<&'m Name>,
    shape: ShapeId,
}

impl<'m> Occurrence<'m> {
    pub(crate) fn shape_id(&self) -> ShapeId {
        self.shape
    }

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

    fn nested_at(&self, nested: &'m NestedValueObjectData) -> NestedValueObjectMetadata<'m> {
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

    pub(crate) fn value_objects(self) -> impl Iterator<Item = NestedValueObjectMetadata<'m>> {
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

    pub(crate) fn element(&self) -> ModelElement {
        ModelElement::ValueObject(
            self.model.entity(self.entity).identity.clone(),
            self.path.iter().map(|&name| name.clone()).collect(),
        )
    }
}

impl<'m> ValueObjectMetadata<'m> {
    fn data(&self) -> &'m ValueObjectData {
        self.model.value_object(self.id)
    }

    pub(crate) fn occurrence(&self) -> Occurrence<'m> {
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

    pub(crate) fn element(&self) -> ModelElement {
        self.occurrence().element()
    }

    pub(crate) fn id(&self) -> ValueObjectId {
        self.id
    }

    pub(crate) fn shape(&self) -> ShapeId {
        self.data().shape
    }
}

impl<'m> NestedValueObjectMetadata<'m> {
    pub(crate) fn into_occurrence(self) -> Occurrence<'m> {
        Occurrence {
            model: self.model,
            entity: self.entity,
            path: self.path,
            shape: self.nested.shape,
        }
    }

    fn occurrence(&self) -> Occurrence<'m> {
        self.clone().into_occurrence()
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
