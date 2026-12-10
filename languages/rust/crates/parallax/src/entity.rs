use std::marker::PhantomData;

use std::borrow::Cow;

use parallax_core::{
    Cardinality, Comparison, EntityDeclaration, EntityIdentity, EntityReference, Error,
    Inheritance, InheritanceStrategy, RelationshipDeclaration, StorageLayout,
};

use crate::field_type::{CarriedScalar, Comparable};
use crate::framework_owned::FrameworkOwned;
use crate::read::{MemberReader, MemberWriter, Predicate, TypedQuery};

/// A struct that `#[derive(Entity)]` declares as an entity.
///
/// Only the derive implements it. A snapshot of an entity's structs is
/// shared between tasks, so an entity is `Send + Sync`.
pub trait Entity: Sized + Send + Sync + 'static {
    /// The struct's field tokens, one per member.
    type Fields;

    const FIELDS: Self::Fields;

    const IDENTITY: EntityIdentity;

    /// The struct's editable fields, which an edit assigns.
    type Draft: Default + Send + Sync + 'static;

    /// The members the framework owns, whose values a snapshot stores
    /// beside the struct.
    #[doc(hidden)]
    type FrameworkOwned: FrameworkOwned;

    #[doc(hidden)]
    fn declaration() -> EntityDeclaration;

    /// The struct whose fields the reader holds, in declaration order.
    #[doc(hidden)]
    fn decode(reader: &mut MemberReader<'_>) -> Result<Self, Error>;

    /// Writes each field, in declaration order.
    #[doc(hidden)]
    fn encode(&self, writer: &mut MemberWriter<'_>);

    /// Writes each field the draft assigns, in declaration order.
    #[doc(hidden)]
    fn encode_draft(draft: &Self::Draft, writer: &mut MemberWriter<'_>);

    /// Every row of the entity.
    #[must_use]
    fn all() -> TypedQuery<Self> {
        TypedQuery::new(Predicate::always())
    }

    /// The rows the predicate `select` builds from the field tokens selects.
    #[must_use]
    fn filter(select: impl FnOnce(&Self::Fields) -> Predicate<Self>) -> TypedQuery<Self> {
        TypedQuery::new(select(&Self::FIELDS))
    }
}

/// The token of one member of the entity `E`, whose field has the type `T`.
pub struct Field<E, T> {
    name: &'static str,
    member: PhantomData<fn() -> (E, T)>,
}

impl<E, T> Field<E, T> {
    #[doc(hidden)]
    #[must_use]
    pub const fn new(name: &'static str) -> Self {
        Self {
            name,
            member: PhantomData,
        }
    }

    /// The member's canonical name.
    #[doc(hidden)]
    #[must_use]
    pub const fn name(&self) -> &'static str {
        self.name
    }

    /// The rows whose member equals `value`, which is never null.
    #[must_use]
    pub fn eq(&self, value: impl Into<T::Operand>) -> Predicate<E>
    where
        T: Comparable,
    {
        Predicate::compare(Comparison::Eq, self.name, value.into().managed())
    }
}

/// The token of one relationship of the entity `E`, which reaches the entity
/// `T`.
pub struct Related<E, T> {
    name: &'static str,
    member: PhantomData<fn() -> (E, T)>,
}

impl<E, T> Related<E, T> {
    #[doc(hidden)]
    #[must_use]
    pub const fn new(name: &'static str) -> Self {
        Self {
            name,
            member: PhantomData,
        }
    }

    /// The relationship's canonical name.
    #[doc(hidden)]
    #[must_use]
    pub const fn name(&self) -> &'static str {
        self.name
    }

    /// The field tokens of the entity the relationship reaches.
    #[doc(hidden)]
    #[must_use]
    pub const fn target_fields(&self) -> T::Fields
    where
        T: Entity,
    {
        T::FIELDS
    }
}

#[doc(hidden)]
#[must_use]
pub fn defining<E, T: Entity>(
    relationship: &Related<E, T>,
    cardinality: Cardinality,
    source: &'static str,
    target_attribute: &'static str,
    dependent: bool,
) -> RelationshipDeclaration {
    RelationshipDeclaration::defining(
        relationship.name(),
        cardinality,
        source,
        EntityReference::Exact(T::IDENTITY),
        target_attribute,
        dependent,
    )
}

#[doc(hidden)]
#[must_use]
pub fn reverse<E, T: Entity>(
    relationship: &Related<E, T>,
    peer: &'static str,
) -> RelationshipDeclaration {
    RelationshipDeclaration::reverse(
        relationship.name(),
        EntityReference::Exact(T::IDENTITY),
        peer,
    )
}

#[doc(hidden)]
#[must_use]
pub fn document_storage(column: &'static str) -> StorageLayout {
    StorageLayout::Document {
        column: Cow::Borrowed(column),
    }
}

#[doc(hidden)]
#[must_use]
pub fn table_per_hierarchy(tag_column: &'static str) -> Inheritance<EntityReference> {
    Inheritance::Root(InheritanceStrategy::TablePerHierarchy {
        tag_column: Cow::Borrowed(tag_column),
    })
}

#[doc(hidden)]
#[must_use]
pub fn table_per_concrete_subtype() -> Inheritance<EntityReference> {
    Inheritance::Root(InheritanceStrategy::TablePerConcreteSubtype)
}

/// A subtype, naming its parent entity where `Self` is the subtype. The
/// subtype's field tokens reach the parent's through it: their `Deref` impl
/// cannot name a trait private to the subtype's module.
#[doc(hidden)]
pub trait Subtype {
    type Parent: Entity;
}

#[doc(hidden)]
#[must_use]
pub fn abstract_subtype<P: Entity>() -> Inheritance<EntityReference> {
    Inheritance::AbstractSubtype {
        parent: EntityReference::Exact(P::IDENTITY),
    }
}

#[doc(hidden)]
#[must_use]
pub fn concrete_subtype<P: Entity>(
    tag_value: Option<&'static str>,
) -> Inheritance<EntityReference> {
    Inheritance::ConcreteSubtype {
        parent: EntityReference::Exact(P::IDENTITY),
        tag_value: tag_value.map(Cow::Borrowed),
    }
}

#[cfg(test)]
mod tests;
