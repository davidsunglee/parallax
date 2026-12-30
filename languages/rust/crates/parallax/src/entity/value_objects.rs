//! What a [`Field`] token offers where its field holds a value object or a
//! list: the value object's fields, its presence where it is optional, and
//! the quantifiers over a list's elements.

use std::marker::PhantomData;
use std::ops::Deref;
use std::sync::{Arc, OnceLock};

use parallax_core::Quantifier;

use super::{BoundScope, Field, Invariant, NestedField, TokenPath, Tokens, Within};
use crate::field_type::FieldType;
use crate::read::Predicate;
use crate::value_object::ValueObject;

/// The tokens a field token reaches past its field: none, or a value
/// object's field tokens, built under the field's path on first use, so
/// that the tokens of a scope stay a constant. They are held behind an
/// `Arc`, so that a token's size never grows with the depth of the value
/// objects past it, and not a `Box`, whose `Sync` takes the compiler more
/// steps per level of that depth to prove.
#[doc(hidden)]
pub trait NestedTokens {
    const EMPTY: Self;
}

/// The nested tokens of a field that holds no single value object.
#[doc(hidden)]
pub struct Unnested;

impl NestedTokens for Unnested {
    const EMPTY: Self = Self;
}

impl<F> NestedTokens for OnceLock<F> {
    const EMPTY: Self = Self::new();
}

/// A list field type, whose elements a quantifier's closure reads through
/// the tokens it binds: a value object's field tokens, or the element's own
/// token.
#[doc(hidden)]
pub trait Collection: FieldType {
    type Element;

    type Tokens<'s>;

    fn tokens<'s>() -> Self::Tokens<'s>;
}

impl<V: ValueObject> Collection for Vec<V> {
    type Element = V;

    type Tokens<'s> = V::Fields<BoundScope<'s, V>>;

    fn tokens<'s>() -> V::Fields<BoundScope<'s, V>> {
        Tokens::SCOPE
    }
}

/// The scope of a quantifier's closure over the list `L`, which
/// dereferences to the element's tokens: a value object's fields, or the
/// scalar element's own token. Its lifetime is fresh for each closure, as
/// a [`RelationshipScope`](super::RelationshipScope)'s is.
pub struct ElementScope<'s, L: Collection> {
    tokens: L::Tokens<'s>,
    scope: PhantomData<Invariant<'s>>,
}

impl<L: Collection> ElementScope<'_, L> {
    fn new() -> Self {
        Self {
            tokens: L::tokens(),
            scope: PhantomData,
        }
    }
}

impl<'s, L: Collection> Deref for ElementScope<'s, L> {
    type Target = L::Tokens<'s>;

    fn deref(&self) -> &Self::Target {
        &self.tokens
    }
}

impl<S, T: FieldType> Field<S, T, NestedField> {
    /// The token of the scalar element a list quantifier binds.
    pub(crate) const fn element() -> Self {
        Self::at(TokenPath::ELEMENT, "")
    }
}

impl<S, V: ValueObject, R> Deref for Field<S, V, R> {
    type Target = V::Fields<S>;

    fn deref(&self) -> &Self::Target {
        built(&self.nested, &self.path, self.name)
    }
}

/// The value object's field tokens, whose comparisons a missing value
/// object leaves unknown.
impl<S, V: ValueObject, R> Deref for Field<S, Option<V>, R> {
    type Target = V::Fields<S>;

    fn deref(&self) -> &Self::Target {
        built(&self.nested, &self.path, self.name)
    }
}

/// The value object's field tokens under the field `name` past `path`,
/// which `nested` holds once built.
fn built<'t, F: Tokens>(
    nested: &'t OnceLock<Arc<F>>,
    path: &TokenPath,
    name: &'static str,
) -> &'t F {
    nested.get_or_init(|| Arc::new(Tokens::under(&path.then(name))))
}

impl<S, V: ValueObject, R> Field<S, Option<V>, R> {
    /// The rows whose field holds a value object.
    #[must_use]
    pub fn exists<O>(&self) -> Predicate<O>
    where
        S: Within<O>,
    {
        self.presence(false)
    }

    /// The rows whose field holds no value object.
    #[must_use]
    pub fn not_exists<O>(&self) -> Predicate<O>
    where
        S: Within<O>,
    {
        self.presence(true)
    }

    fn presence<O>(&self, negated: bool) -> Predicate<O> {
        Predicate::operation(
            self.subject(),
            Ok(self.lowered(|path| parallax_core::Predicate::Presence {
                path,
                condition: None,
                negated,
            })),
        )
    }
}

impl<S, T: Collection, R> Field<S, T, R> {
    /// The rows with an element that the predicate `condition` builds from
    /// its own scope selects.
    #[must_use]
    pub fn any<O>(
        &self,
        condition: impl for<'s> FnOnce(&ElementScope<'s, T>) -> Predicate<BoundScope<'s, T::Element>>,
    ) -> Predicate<O>
    where
        S: Within<O>,
    {
        self.quantified(Quantifier::Any, Some(condition(&ElementScope::new())))
    }

    /// The rows each of whose elements the predicate `condition` builds
    /// from its own scope selects, which an empty list satisfies. An
    /// element the predicate finds unknown is a counterexample.
    #[must_use]
    pub fn all<O>(
        &self,
        condition: impl for<'s> FnOnce(&ElementScope<'s, T>) -> Predicate<BoundScope<'s, T::Element>>,
    ) -> Predicate<O>
    where
        S: Within<O>,
    {
        self.quantified(Quantifier::All, Some(condition(&ElementScope::new())))
    }

    /// The rows with no element that the predicate `condition` builds from
    /// its own scope selects.
    #[must_use]
    pub fn none<O>(
        &self,
        condition: impl for<'s> FnOnce(&ElementScope<'s, T>) -> Predicate<BoundScope<'s, T::Element>>,
    ) -> Predicate<O>
    where
        S: Within<O>,
    {
        self.quantified(Quantifier::None, Some(condition(&ElementScope::new())))
    }

    /// The rows whose list holds no element.
    #[must_use]
    pub fn is_empty<O>(&self) -> Predicate<O>
    where
        S: Within<O>,
    {
        self.quantified::<T, O>(Quantifier::None, None)
    }

    /// The rows whose list holds an element.
    #[must_use]
    pub fn not_empty<O>(&self) -> Predicate<O>
    where
        S: Within<O>,
    {
        self.quantified::<T, O>(Quantifier::Any, None)
    }

    fn quantified<C, O>(
        &self,
        quantifier: Quantifier,
        condition: Option<Predicate<C>>,
    ) -> Predicate<O> {
        Predicate::related(condition, |condition| {
            self.lowered(|path| parallax_core::Predicate::Quantified {
                quantifier,
                path,
                condition,
            })
        })
    }
}
