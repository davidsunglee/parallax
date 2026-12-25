//! A predicate's canonical document: each path as the scope it is read in
//! spells it, each literal as its field's declared type admits it, and each
//! Subtype Selection's alternatives in canonical order.

use std::borrow::Cow;

use super::{Anchor, Element, NODE_KEYS, NodeKind, Path, Predicate, PredicateScope, Resolution};
use crate::inheritance::{SubtypeSelection, identities};
use crate::model::{EntityIdentity, EntityMetadata};

/// How a document states a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocumentPath<'p> {
    /// The text its `path`, `attr` or `rel` holds, Entity-qualified or
    /// relative, which is how the path displays.
    Spelled(&'p Path),
    /// No text: the operation omits its path and reads the bound scalar
    /// element.
    BoundElement,
}

impl Resolution {
    /// Respells `path`, which resolved at `position` and there names
    /// `entity`, where the query is respelled.
    pub(crate) fn respell_path(
        &self,
        path: &mut Path,
        entity: &EntityIdentity,
        position: &PredicateScope<'_>,
    ) {
        if self.respells {
            path.anchor = match position.element {
                Some(Element::Scalar(_)) => Anchor::BoundElement,
                _ if position.queried => Anchor::QueriedEntity(entity.to_string()),
                _ => Anchor::BoundObject,
            };
        }
    }

    /// Respells `selection`, which resolved to `alternatives`, where the
    /// query is respelled.
    pub(crate) fn respell_selection(
        &self,
        selection: &mut SubtypeSelection,
        alternatives: &[EntityMetadata<'_>],
    ) {
        if self.respells {
            *selection = SubtypeSelection::naming(&identities(alternatives));
        }
    }
}

impl NodeKind {
    /// The key a document names the kind by.
    #[must_use]
    pub fn key(self) -> &'static str {
        let key = NODE_KEYS
            .iter()
            .find_map(|&(key, kind)| (kind == self).then_some(key));
        key.unwrap_or_else(|| unreachable!("every kind of node has a key"))
    }
}

impl Path {
    /// The path of the field `name` of `entity`.
    pub(crate) fn qualified(entity: &EntityIdentity, name: &str) -> Self {
        Self {
            anchor: Anchor::QueriedEntity(entity.to_string()),
            fields: vec![Cow::Owned(name.to_owned())],
        }
    }

    /// The path as a document states it; none for one that names a field of
    /// whichever scope encloses it, whose spelling depends on the model.
    #[must_use]
    pub fn document(&self) -> Option<DocumentPath<'_>> {
        match self.anchor {
            Anchor::QueriedEntity(_) | Anchor::BoundObject => Some(DocumentPath::Spelled(self)),
            Anchor::BoundElement => Some(DocumentPath::BoundElement),
            Anchor::EnclosingScope => None,
        }
    }
}

impl Predicate {
    /// The kind of the predicate's own node.
    #[must_use]
    pub fn kind(&self) -> NodeKind {
        match *self {
            Self::Constant(constant) => NodeKind::Constant(constant),
            Self::Compare { operator, .. } => NodeKind::Compare(operator),
            Self::Between { .. } => NodeKind::Between,
            Self::NullCheck { is_null, .. } => NodeKind::NullCheck { is_null },
            Self::Match { operator, .. } => NodeKind::Match(operator),
            Self::Membership { negated, .. } => NodeKind::Membership { negated },
            Self::And(_) => NodeKind::And,
            Self::Or(_) => NodeKind::Or,
            Self::Not(_) => NodeKind::Not,
            Self::Group(_) => NodeKind::Group,
            Self::Quantified { quantifier, .. } => NodeKind::Quantified(quantifier),
            Self::Presence { negated, .. } => NodeKind::Presence { negated },
            Self::Narrow { .. } => NodeKind::Narrow,
        }
    }
}
