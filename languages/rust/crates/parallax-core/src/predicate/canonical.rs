//! A predicate's canonical document: each path as the scope it is read in
//! spells it, each literal as its field's declared type admits it, and each
//! Subtype Selection's alternatives in canonical order.

use std::borrow::Cow;

use super::{
    Anchor, Element, Ending, NODE_KEYS, NodeKind, Path, Predicate, PredicateScope, Reading,
    compared,
};
use crate::error::Error;
use crate::inheritance::{Narrowing, SubtypeSelection, resolve};
use crate::model::{EntityIdentity, EntityMetadata, FieldMetadata};
use crate::wire::ScalarInput;

/// How a document states a path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DocumentPath {
    /// The text its `path`, `attr` or `rel` holds, Entity-qualified or
    /// relative.
    Spelled(String),
    /// No text: the operation omits its path and reads the bound scalar
    /// element.
    BoundElement,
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
    /// The path of the field `name` of `entity`, spelled canonically.
    pub(crate) fn qualified(entity: &EntityIdentity, name: &str) -> Self {
        Self {
            anchor: Anchor::QueriedEntity(entity.to_string()),
            fields: vec![Cow::Owned(name.to_owned())],
        }
    }

    /// The path as a document states it; none for one that names a field of
    /// whichever scope encloses it, whose spelling depends on the model.
    #[must_use]
    pub fn document(&self) -> Option<DocumentPath> {
        match self.anchor {
            Anchor::QueriedEntity(_) | Anchor::BoundObject => {
                Some(DocumentPath::Spelled(self.to_string()))
            }
            Anchor::BoundElement => Some(DocumentPath::BoundElement),
            Anchor::EnclosingScope => None,
        }
    }

    /// The path as the canonical document spells it where `position` reads
    /// it. A queried position's names an entity: the one its author named,
    /// and otherwise the one declaring its first field.
    pub(crate) fn canonical(&self, position: &PredicateScope<'_>) -> Result<Self, Error> {
        let start = self.anchored(position)?;
        let anchor = match position.element {
            Some(Element::Scalar(_)) => Anchor::BoundElement,
            _ if !position.queried => Anchor::BoundObject,
            _ => Anchor::QueriedEntity(match self.anchor {
                Anchor::QueriedEntity(_) => start.identity().to_string(),
                _ => self.declaring(start).to_string(),
            }),
        };
        Ok(Self {
            anchor,
            fields: self.fields.clone(),
        })
    }

    /// The entity declaring the path's first field, which `start` has.
    fn declaring<'m>(&self, start: EntityMetadata<'m>) -> &'m EntityIdentity {
        let name = self.fields.first().map_or("", AsRef::as_ref);
        let declaring = start
            .relationship(name)
            .map(|relationship| relationship.entity().identity())
            .or_else(|| {
                let field = start.any_field_named(name)?;
                Some(match start.field_at(field) {
                    FieldMetadata::Attribute(attribute) => attribute.entity(),
                    FieldMetadata::ValueObject(value_object) => value_object.entity(),
                })
            });
        declaring.unwrap_or_else(|| start.identity())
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

    /// The predicate's canonical document at `position`, which
    /// [`resolve`](Self::resolve) admits it at: the nodes its author wrote,
    /// in their order.
    pub(crate) fn canonical(self, position: &PredicateScope<'_>) -> Result<Self, Error> {
        let literals = |subject: &Path, operands: Vec<ScalarInput>| {
            let declared = subject.subject_at(position, Reading::Value)?.neutral_type;
            operands
                .into_iter()
                .map(|operand| compared(operand, declared, subject).map(ScalarInput::Value))
                .collect::<Result<Vec<_>, Error>>()
        };
        let literal =
            |subject: &Path, operand| literals(subject, vec![operand]).map(|mut one| one.remove(0));
        Ok(match self {
            Self::Constant(constant) => Self::Constant(constant),
            Self::Compare {
                operator,
                subject,
                operand,
            } => Self::Compare {
                operator,
                operand: literal(&subject, operand)?,
                subject: subject.canonical(position)?,
            },
            Self::Between {
                subject,
                lower,
                upper,
            } => Self::Between {
                lower: literal(&subject, lower)?,
                upper: literal(&subject, upper)?,
                subject: subject.canonical(position)?,
            },
            Self::NullCheck { subject, is_null } => Self::NullCheck {
                subject: subject.canonical(position)?,
                is_null,
            },
            Self::Match {
                operator,
                subject,
                pattern,
                case_insensitive,
            } => Self::Match {
                operator,
                subject: subject.canonical(position)?,
                pattern,
                case_insensitive,
            },
            Self::Membership {
                subject,
                operands,
                negated,
            } => Self::Membership {
                operands: literals(&subject, operands)?,
                subject: subject.canonical(position)?,
                negated,
            },
            Self::And(operands) => Self::And(canonical_each(operands, position)?),
            Self::Or(operands) => Self::Or(canonical_each(operands, position)?),
            Self::Not(operand) => Self::Not(Box::new(operand.canonical(position)?)),
            Self::Group(operand) => Self::Group(Box::new(operand.canonical(position)?)),
            Self::Quantified {
                quantifier,
                path,
                condition,
            } => Self::Quantified {
                quantifier,
                condition: canonical_condition(condition, &path, position)?,
                path: path.canonical(position)?,
            },
            Self::Presence {
                path,
                condition,
                negated,
            } => Self::Presence {
                condition: canonical_condition(condition, &path, position)?,
                path: path.canonical(position)?,
                negated,
            },
            Self::Narrow {
                path,
                selection,
                operand,
            } => {
                let (active, narrowing) = match &path {
                    Some(path) => (path.binding(position)?, Narrowing::RelationshipTarget),
                    None if position.queried => (position.clone(), Narrowing::Position),
                    None => (position.clone(), Narrowing::RelationshipTarget),
                };
                let concretes = resolve(&selection, active.entity, &active.concretes, narrowing)?;
                Self::Narrow {
                    path: path.map(|path| path.canonical(position)).transpose()?,
                    selection: SubtypeSelection::naming(selection.identities(position.entity)?),
                    operand: Box::new(operand.canonical(&active.narrowed(concretes))?),
                }
            }
        })
    }
}

fn canonical_each(
    operands: Vec<Predicate>,
    position: &PredicateScope<'_>,
) -> Result<Vec<Predicate>, Error> {
    operands
        .into_iter()
        .map(|operand| operand.canonical(position))
        .collect()
}

/// The canonical `condition` of the scope that a quantifier over `path`, or
/// a presence test of it, binds at `position`.
fn canonical_condition(
    condition: Option<Box<Predicate>>,
    path: &Path,
    position: &PredicateScope<'_>,
) -> Result<Option<Box<Predicate>>, Error> {
    condition
        .map(|condition| {
            let scope = path.binding(position)?;
            condition.canonical(&scope).map(Box::new)
        })
        .transpose()
}

impl Path {
    /// The scope an operation binding what the path names opens at
    /// `position`: over the entity its relationship reaches, or over each
    /// element of its collection.
    fn binding<'m>(&self, position: &PredicateScope<'m>) -> Result<PredicateScope<'m>, Error> {
        match self.walk(position)?.ending {
            Ending::Relationship(relationship) => {
                Ok(PredicateScope::bound_whole(relationship.target()))
            }
            ending => Ok(position.binding(self.element_of(ending)?)),
        }
    }
}
