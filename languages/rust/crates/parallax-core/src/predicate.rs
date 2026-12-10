//! Predicate: the canonical tree every query surface builds, and its
//! resolution against the scope it selects in.

use std::borrow::Cow;
use std::fmt;

use crate::error::{Error, ErrorKind};
use crate::model::{EntityMetadata, MemberPosition, Spelled};
use crate::port::Bind;
use crate::value::{Inadmissible, Value};
use crate::wire::Literal;

/// Which objects a query selects, as the canonical document's nodes state it.
#[derive(Debug, Clone, PartialEq)]
pub enum Predicate {
    /// `true` selects every object and `false` none.
    Constant(bool),
    Compare {
        operator: Comparison,
        subject: Path,
        operand: Operand,
    },
    /// `in`: the subject equals one of the operands.
    Membership {
        subject: Path,
        operands: Vec<Operand>,
    },
}

/// A comparison of a subject with one operand.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Comparison {
    Eq,
}

/// A predicate node's kind, named by its document's one key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeKind {
    Constant(bool),
    Compare(Comparison),
    Membership,
}

/// Each node kind's document key: the one table a document reader and a
/// message spell node kinds from.
const NODE_KEYS: [(&str, NodeKind); 4] = [
    ("true", NodeKind::Constant(true)),
    ("false", NodeKind::Constant(false)),
    ("eq", NodeKind::Compare(Comparison::Eq)),
    ("in", NodeKind::Membership),
];

impl NodeKind {
    /// The kind a document's node key names.
    #[must_use]
    pub fn from_key(key: &str) -> Option<Self> {
        NODE_KEYS
            .iter()
            .find_map(|&(candidate, kind)| (candidate == key).then_some(kind))
    }

    /// Every node key, in the table's order.
    pub fn keys() -> impl ExactSizeIterator<Item = &'static str> {
        NODE_KEYS.iter().map(|&(key, _)| key)
    }
}

/// A subject's path: the members it follows from its anchor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Path {
    anchor: Anchor,
    members: Vec<Cow<'static, str>>,
}

/// What a path's first member is a member of.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Anchor {
    /// A document's Entity-qualified path, legal at the queried position
    /// alone: the entity as the document spells it, bare or canonical.
    QueriedEntity(String),
    /// A document's relative path, legal only inside a scope a quantifier
    /// or a presence test binds.
    BoundObject,
    /// A Typed token or a Wire builder's member name, which reads from
    /// whichever scope encloses it.
    EnclosingScope,
}

impl Path {
    /// The path a Typed token names: one member of the enclosing scope.
    #[must_use]
    pub fn member(name: &'static str) -> Self {
        Self {
            anchor: Anchor::EnclosingScope,
            members: vec![Cow::Borrowed(name)],
        }
    }

    /// The path a Wire builder names: one member of the enclosing scope.
    #[must_use]
    pub fn named(name: impl Into<String>) -> Self {
        Self {
            anchor: Anchor::EnclosingScope,
            members: vec![Cow::Owned(name.into())],
        }
    }

    /// The path a document spells, Entity-qualified or relative, split by
    /// case alone: its last segment that begins uppercase is the Entity's
    /// local name. `None` when the text is neither spelling.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let segments: Vec<&str> = text.split('.').collect();
        let entity = segments
            .iter()
            .rposition(|segment| starts(segment, char::is_ascii_uppercase));
        let (anchor, members) = match entity {
            Some(local) => {
                let (spelled, members) = segments.split_at(local + 1);
                (spells_entity(spelled) && !members.is_empty()).then_some(())?;
                (Anchor::QueriedEntity(spelled.join(".")), members)
            }
            None => (Anchor::BoundObject, &segments[..]),
        };
        members
            .iter()
            .all(|member| is_identifier(member))
            .then(|| Self {
                anchor,
                members: members
                    .iter()
                    .map(|member| Cow::Owned((*member).to_owned()))
                    .collect(),
            })
    }

    /// The member of `entity` the path names at the queried position.
    fn resolve(&self, entity: EntityMetadata<'_>) -> Result<MemberPosition, Error> {
        match &self.anchor {
            Anchor::EnclosingScope => {}
            Anchor::BoundObject => {
                return Err(Error::new(
                    ErrorKind::Usage,
                    "predicate-subject-outside-scope",
                    format!(
                        "{self} is a relative path, which no scope binds at the queried position"
                    ),
                ));
            }
            Anchor::QueriedEntity(spelling) => match entity.spelled(spelling) {
                Spelled::One(spelled) if spelled.id() == entity.id() => {}
                Spelled::One(spelled) => {
                    return Err(Error::new(
                        ErrorKind::Usage,
                        "attribute-outside-active-position",
                        format!(
                            "{self} names {}, which is not the queried entity {}",
                            spelled.identity(),
                            entity.identity()
                        ),
                    ));
                }
                Spelled::Ambiguous => {
                    return Err(Error::new(
                        ErrorKind::Usage,
                        "reference-ambiguous-entity-name",
                        format!(
                            "{self} spells {spelling}, which entities of several namespaces share"
                        ),
                    ));
                }
                Spelled::Unknown => {
                    return Err(Error::new(
                        ErrorKind::Usage,
                        "entity-not-in-model",
                        format!("the model holds no entity {spelling}, which {self} names"),
                    ));
                }
            },
        }
        let unknown = |name: &str| {
            Error::new(
                ErrorKind::Usage,
                "path-unknown-member",
                format!("{} has no member {name}", entity.identity()),
            )
        };
        let mut members = self.members.iter();
        let name = members.next().map_or("", |name| name.as_ref());
        let member = entity.member_named(name).ok_or_else(|| unknown(name))?;
        match members.next() {
            None => Ok(member),
            Some(beyond) => Err(unknown(&format!("{name}.{beyond}"))),
        }
    }
}

impl fmt::Display for Path {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Anchor::QueriedEntity(entity) = &self.anchor {
            write!(formatter, "{entity}.")?;
        }
        formatter.write_str(&self.members.join("."))
    }
}

/// Whether `text` spells an Entity as a document's target does: its local
/// name, bare or after a dotted namespace.
#[must_use]
pub fn is_entity_spelling(text: &str) -> bool {
    spells_entity(&text.split('.').collect::<Vec<_>>())
}

fn spells_entity(segments: &[&str]) -> bool {
    segments.split_last().is_some_and(|(name, namespace)| {
        is_local_name(name)
            && namespace
                .iter()
                .all(|segment| is_namespace_segment(segment))
    })
}

fn starts(segment: &str, test: fn(&char) -> bool) -> bool {
    segment.chars().next().as_ref().is_some_and(test)
}

fn is_namespace_segment(segment: &str) -> bool {
    starts(segment, char::is_ascii_lowercase)
        && segment
            .chars()
            .all(|character| character.is_ascii_lowercase() || character.is_ascii_digit())
}

fn is_local_name(segment: &str) -> bool {
    starts(segment, char::is_ascii_uppercase) && segment.chars().all(|c| c.is_ascii_alphanumeric())
}

fn is_identifier(segment: &str) -> bool {
    starts(segment, char::is_ascii_lowercase)
        && segment
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '_')
}

/// What a subject is compared with.
#[derive(Debug, Clone, PartialEq)]
pub enum Operand {
    /// A Typed token's or a Wire builder's value, judged against the
    /// member's type.
    Managed(Value),
    /// A document's literal, decoded by the member's type.
    Serialized(Literal),
}

impl Operand {
    /// The value the operand gives the member at `member`, which `subject`
    /// names.
    fn value(
        self,
        entity: EntityMetadata<'_>,
        member: MemberPosition,
        subject: &Path,
    ) -> Result<Value, Error> {
        let declared = entity.member(member).neutral_type();
        match self {
            Self::Managed(value) => {
                let float = matches!(value, Value::Float32(_) | Value::Float64(_));
                value.admitted_as(declared).map_err(|refused| {
                    let why = match refused {
                        Inadmissible::TypeMismatch => "a value of another type",
                        Inadmissible::OutOfSpace if float => "a float that is not finite",
                        Inadmissible::OutOfSpace => "a value outside its declared type",
                    };
                    Error::new(
                        ErrorKind::Usage,
                        "operand-invalid",
                        format!("{subject} is compared with {why}"),
                    )
                })
            }
            Self::Serialized(literal) => {
                let refusal = |code: &'static str, why: &dyn fmt::Display| {
                    Error::new(
                        ErrorKind::Usage,
                        code,
                        format!("{subject} is compared with a literal {why}"),
                    )
                };
                let spelled = format!("{literal:?}");
                literal
                    .decode(declared)
                    .map_err(|refused| {
                        refusal(refused.code(), &format_args!("{spelled}: {refused}"))
                    })?
                    .admitted_as(declared)
                    .map_err(|_| {
                        refusal(
                            "neutral-literal-out-of-space",
                            &format_args!("{spelled} outside its declared type"),
                        )
                    })
            }
        }
    }
}

/// What a resolved predicate's SQL depends on: its nodes and the members
/// they read, and no operand value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum PredicateShape {
    Constant(bool),
    Compare(Comparison, MemberPosition),
    /// One array bind of the operands.
    Membership(MemberPosition),
}

/// A predicate resolved against the queried entity: its shape, and the
/// values it binds, in the shape's bind order.
pub(crate) struct Resolved {
    pub(crate) shape: PredicateShape,
    pub(crate) binds: Vec<Bind>,
}

impl Predicate {
    /// The predicate resolved at the queried position of `entity`.
    pub(crate) fn resolve(self, entity: EntityMetadata<'_>) -> Result<Resolved, Error> {
        Ok(match self {
            Self::Constant(constant) => Resolved {
                shape: PredicateShape::Constant(constant),
                binds: Vec::new(),
            },
            Self::Compare {
                operator,
                subject,
                operand,
            } => {
                let member = subject.resolve(entity)?;
                Resolved {
                    shape: PredicateShape::Compare(operator, member),
                    binds: vec![Bind::Scalar(operand.value(entity, member, &subject)?)],
                }
            }
            Self::Membership { subject, operands } => {
                let member = subject.resolve(entity)?;
                if operands.is_empty() {
                    return Err(Error::new(
                        ErrorKind::Usage,
                        "operand-invalid",
                        format!("{subject} is compared with an empty list"),
                    ));
                }
                let values = operands
                    .into_iter()
                    .map(|operand| operand.value(entity, member, &subject))
                    .collect::<Result<_, _>>()?;
                Resolved {
                    shape: PredicateShape::Membership(member),
                    binds: vec![Bind::Array(entity.member(member).neutral_type(), values)],
                }
            }
        })
    }
}
