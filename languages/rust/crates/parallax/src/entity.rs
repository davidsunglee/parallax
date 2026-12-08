use std::marker::PhantomData;

use std::borrow::Cow;

use parallax_core::{
    EntityDeclaration, EntityIdentity, EntityReference, Inheritance, InheritanceStrategy,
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
