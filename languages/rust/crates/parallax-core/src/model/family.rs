//! What one entity's declaration says about its place in an inheritance
//! family, and the references that name a parent.

use std::borrow::Cow;

use super::identity::EntityIdentity;

/// How an inheritance family maps to tables, as its root declares it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum InheritanceStrategy {
    /// One shared table, whose tag column carries each row's concrete
    /// subtype.
    TablePerHierarchy { tag_column: Cow<'static, str> },
    /// One table per concrete subtype.
    TablePerConcreteSubtype,
}

/// An entity's position in its family. The variant is the role: the root
/// declares the strategy, and every subtype names its parent.
#[doc(hidden)]
#[derive(Debug, Clone)]
pub enum Inheritance<P> {
    Root(InheritanceStrategy),
    AbstractSubtype {
        parent: P,
    },
    ConcreteSubtype {
        parent: P,
        tag_value: Option<Cow<'static, str>>,
    },
}

/// An entity as a declaration names it: a bare name, resolved in the
/// declaring entity's namespace, or an exact identity.
#[doc(hidden)]
#[derive(Debug, Clone)]
pub enum EntityReference {
    Relative(Cow<'static, str>),
    Exact(EntityIdentity),
}

/// A family fact a descriptor states where the closed inheritance shape has
/// no place for it. The Inheritance Rule Set refuses each, so no accepted
/// model holds one.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MisplacedFamilyFact {
    /// A subtype declares the family strategy, which only its root declares.
    SubtypeStrategy,
    /// A table-per-concrete-subtype root declares a tag column, which only a
    /// shared table has.
    TablePerConcreteSubtypeTag,
}

impl<P> Inheritance<P> {
    pub(crate) fn parent(&self) -> Option<&P> {
        match self {
            Self::Root(_) => None,
            Self::AbstractSubtype { parent } | Self::ConcreteSubtype { parent, .. } => Some(parent),
        }
    }

    /// The same position with its parent replaced by what `resolve` makes of
    /// it.
    pub(crate) fn try_map_parent<Q, E>(
        self,
        resolve: impl FnOnce(P) -> Result<Q, E>,
    ) -> Result<Inheritance<Q>, E> {
        Ok(match self {
            Self::Root(strategy) => Inheritance::Root(strategy),
            Self::AbstractSubtype { parent } => Inheritance::AbstractSubtype {
                parent: resolve(parent)?,
            },
            Self::ConcreteSubtype { parent, tag_value } => Inheritance::ConcreteSubtype {
                parent: resolve(parent)?,
                tag_value,
            },
        })
    }
}

impl EntityReference {
    /// The reference a declaration string spells: exact when it is qualified
    /// by a dotted namespace, relative otherwise.
    #[must_use]
    pub fn parse(text: &str) -> Self {
        match text.rsplit_once('.') {
            Some((namespace, name)) => Self::Exact(EntityIdentity::from_strings(
                Some(namespace.to_owned()),
                name.to_owned(),
            )),
            None => Self::Relative(Cow::Owned(text.to_owned())),
        }
    }

    /// The identity the reference names from a declaration of `owner`.
    pub(crate) fn resolve(&self, owner: &EntityIdentity) -> EntityIdentity {
        match self {
            Self::Relative(name) => {
                EntityIdentity::from_names(owner.namespace_name().cloned(), name.clone())
            }
            Self::Exact(identity) => identity.clone(),
        }
    }
}
