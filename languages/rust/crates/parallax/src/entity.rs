use std::marker::PhantomData;

use std::borrow::Cow;

use parallax_core::{
    Cardinality, EntityDeclaration, EntityIdentity, EntityReference, Inheritance,
    InheritanceStrategy, RelationshipDeclaration, StorageLayout,
};

/// A struct that `#[derive(Entity)]` declares as an entity.
///
/// Only the derive implements it.
pub trait Entity: Sized + 'static {
    /// The struct's field tokens, one per member.
    type Fields;

    const FIELDS: Self::Fields;

    const IDENTITY: EntityIdentity;

    #[doc(hidden)]
    fn declaration() -> EntityDeclaration;
}

/// The target type of the relationship at `POSITION` in an entity's header.
/// The derive implements it on the entity, so `Self` in the type, however it
/// is spelled, means that entity, as it cannot in the tokens struct beside it.
#[doc(hidden)]
pub trait RelationshipTarget<const POSITION: usize> {
    type Target;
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
pub fn document_layout(column: &'static str) -> StorageLayout {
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
