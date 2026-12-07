use std::marker::PhantomData;

use parallax_core::{EntityDeclaration, EntityIdentity};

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

#[cfg(test)]
mod tests {
    use super::Field;

    /// The derive builds field tokens in a constant; this builds one at run time.
    #[test]
    fn a_field_token_carries_its_canonical_name() {
        assert_eq!(Field::<(), i64>::new("orderId").name(), "orderId");
    }
}
