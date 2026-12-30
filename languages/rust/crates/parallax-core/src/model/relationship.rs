//! What a relationship declaration says: a defining direction, which owns the
//! join, or the reverse of one, and the order of the entities it reaches.

use std::borrow::Cow;

use super::declaration::Multiplicity;
use super::family::EntityReference;
use super::identity::Name;

/// How many entities stand on each side of a defining join. Direct
/// many-to-many has no variant: an association entity models it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RelationshipCardinality {
    OneToOne,
    ManyToOne,
    OneToMany,
}

/// The direction a relationship's ordering term sorts in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SortDirection {
    #[default]
    Ascending,
    Descending,
}

/// Where an ordering term sorts a null, whatever its direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum NullPlacement {
    NullsFirst,
    #[default]
    NullsLast,
}

/// A relationship as a frontend declares it: its name, whether it defines a
/// join or reverses another relationship, and its ordering terms, each naming
/// an attribute of the entities it reaches.
#[doc(hidden)]
#[derive(Debug, Clone)]
pub struct RelationshipDeclaration {
    pub(crate) name: Name,
    pub(crate) form: DeclaredForm,
    pub(crate) order_by: Vec<OrderDeclaration>,
}

#[derive(Debug, Clone)]
pub(crate) enum DeclaredForm {
    Defining {
        cardinality: RelationshipCardinality,
        source: Name,
        target: EntityReference,
        target_attribute: Name,
        dependent: bool,
    },
    Reverse {
        entity: EntityReference,
        relationship: Name,
    },
}

/// One ordering term: an attribute of the entities a relationship reaches,
/// by name, and how it sorts.
#[doc(hidden)]
#[derive(Debug, Clone)]
pub struct OrderDeclaration {
    pub(crate) attribute: Name,
    pub(crate) direction: SortDirection,
    pub(crate) nulls: NullPlacement,
}

impl RelationshipCardinality {
    /// How many entities stand on the declaring side.
    #[must_use]
    pub const fn source(self) -> Multiplicity {
        match self {
            Self::OneToOne | Self::OneToMany => Multiplicity::One,
            Self::ManyToOne => Multiplicity::Many,
        }
    }

    /// How many entities stand on the side the join reaches.
    #[must_use]
    pub const fn target(self) -> Multiplicity {
        match self {
            Self::OneToOne | Self::ManyToOne => Multiplicity::One,
            Self::OneToMany => Multiplicity::Many,
        }
    }
}

impl RelationshipDeclaration {
    /// A defining relationship, joining its entity's `source` attribute to
    /// the `target_attribute` of the entity `target` names. A `dependent`
    /// one owns the entities it reaches.
    #[must_use]
    pub fn defining(
        name: impl Into<Cow<'static, str>>,
        cardinality: RelationshipCardinality,
        source: impl Into<Cow<'static, str>>,
        target: EntityReference,
        target_attribute: impl Into<Cow<'static, str>>,
        dependent: bool,
    ) -> Self {
        Self {
            name: name.into(),
            form: DeclaredForm::Defining {
                cardinality,
                source: source.into(),
                target,
                target_attribute: target_attribute.into(),
                dependent,
            },
            order_by: Vec::new(),
        }
    }

    /// The reverse of the relationship `relationship` that `entity`
    /// declares.
    #[must_use]
    pub fn reverse(
        name: impl Into<Cow<'static, str>>,
        entity: EntityReference,
        relationship: impl Into<Cow<'static, str>>,
    ) -> Self {
        Self {
            name: name.into(),
            form: DeclaredForm::Reverse {
                entity,
                relationship: relationship.into(),
            },
            order_by: Vec::new(),
        }
    }

    #[must_use]
    pub fn order_by(self, terms: impl IntoIterator<Item = OrderDeclaration>) -> Self {
        Self {
            order_by: self.order_by.into_iter().chain(terms).collect(),
            ..self
        }
    }
}

impl OrderDeclaration {
    #[must_use]
    pub fn new(
        attribute: impl Into<Cow<'static, str>>,
        direction: SortDirection,
        nulls: NullPlacement,
    ) -> Self {
        Self {
            attribute: attribute.into(),
            direction,
            nulls,
        }
    }
}
