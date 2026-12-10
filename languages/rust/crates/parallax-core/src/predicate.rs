//! Predicate: the canonical tree every query surface builds, and its
//! resolution against the scope it selects in.

use std::borrow::Cow;
use std::cmp::Ordering;
use std::fmt;
use std::sync::Arc;

use crate::error::{Error, ErrorKind};
use crate::model::{EntityMetadata, MemberPosition, Multiplicity, Spelled};
use crate::neutral_type::NeutralType;
use crate::port::Bind;
use crate::supported::unsupported;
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
    /// `between`: the subject lies in the inclusive range.
    Between {
        subject: Path,
        lower: Operand,
        upper: Operand,
    },
    /// `isNull`, or `isNotNull` where `is_null` is false.
    NullCheck {
        subject: Path,
        is_null: bool,
    },
    /// A string operator: `pattern` is the pattern itself for `like` and
    /// `notLike`, and literal text for the affix operators.
    Match {
        operator: StringMatch,
        subject: Path,
        pattern: String,
        case_insensitive: bool,
    },
    /// `in`, or `notIn` where `negated`: the subject equals one of the
    /// operands.
    Membership {
        subject: Path,
        operands: Vec<Operand>,
        negated: bool,
    },
    And(Vec<Predicate>),
    Or(Vec<Predicate>),
    Not(Box<Predicate>),
    /// An explicit nesting, which keeps its operand one term.
    Group(Box<Predicate>),
}

/// A comparison of a subject with one operand.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Comparison {
    Eq,
    NotEq,
    GreaterThan,
    GreaterThanEquals,
    LessThan,
    LessThanEquals,
}

/// A string operator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StringMatch {
    Like,
    NotLike,
    StartsWith,
    EndsWith,
    Contains,
}

/// A predicate node's kind, named by its document's one key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeKind {
    Constant(bool),
    Compare(Comparison),
    Between,
    NullCheck { is_null: bool },
    Match(StringMatch),
    Membership { negated: bool },
    And,
    Or,
    Not,
    Group,
}

/// Each node kind's document key: the one table a document reader and a
/// message spell node kinds from.
const NODE_KEYS: [(&str, NodeKind); 22] = [
    ("true", NodeKind::Constant(true)),
    ("false", NodeKind::Constant(false)),
    ("eq", NodeKind::Compare(Comparison::Eq)),
    ("notEq", NodeKind::Compare(Comparison::NotEq)),
    ("greaterThan", NodeKind::Compare(Comparison::GreaterThan)),
    (
        "greaterThanEquals",
        NodeKind::Compare(Comparison::GreaterThanEquals),
    ),
    ("lessThan", NodeKind::Compare(Comparison::LessThan)),
    (
        "lessThanEquals",
        NodeKind::Compare(Comparison::LessThanEquals),
    ),
    ("between", NodeKind::Between),
    ("isNull", NodeKind::NullCheck { is_null: true }),
    ("isNotNull", NodeKind::NullCheck { is_null: false }),
    ("like", NodeKind::Match(StringMatch::Like)),
    ("notLike", NodeKind::Match(StringMatch::NotLike)),
    ("startsWith", NodeKind::Match(StringMatch::StartsWith)),
    ("endsWith", NodeKind::Match(StringMatch::EndsWith)),
    ("contains", NodeKind::Match(StringMatch::Contains)),
    ("in", NodeKind::Membership { negated: false }),
    ("notIn", NodeKind::Membership { negated: true }),
    ("and", NodeKind::And),
    ("or", NodeKind::Or),
    ("not", NodeKind::Not),
    ("group", NodeKind::Group),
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
    /// A document's omitted path, which reads the scalar element a
    /// scalar-collection quantifier binds and follows no member.
    BoundElement,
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

    /// The subject of a document's operation that omits its path: the
    /// scalar element a scalar-collection quantifier binds.
    #[must_use]
    pub fn element() -> Self {
        Self {
            anchor: Anchor::BoundElement,
            members: Vec::new(),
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

    /// An attribute reference as a document spells one: an Entity, bare or
    /// canonical, and one member of it. `None` for any other text.
    #[must_use]
    pub fn parse_attribute(text: &str) -> Option<Self> {
        Self::parse(text).filter(|path| {
            matches!(path.anchor, Anchor::QueriedEntity(_)) && path.members.len() == 1
        })
    }

    /// The member of `entity` the path names at the queried position.
    fn resolve(&self, entity: EntityMetadata<'_>) -> Result<MemberPosition, Error> {
        let outside =
            |why: String| Error::new(ErrorKind::Usage, "predicate-subject-outside-scope", why);
        match &self.anchor {
            Anchor::EnclosingScope => {}
            Anchor::BoundObject => {
                return Err(outside(format!(
                    "{self} is a relative path, which no scope binds at the queried position"
                )));
            }
            Anchor::BoundElement => {
                return Err(outside(
                    "an operation without a path reads the scalar element a quantifier binds, \
                     and none encloses it"
                        .to_owned(),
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
        let Some(member) = entity.member_named(name) else {
            return Err(if entity.value_object(name).is_some() {
                unsupported(entity)
            } else if entity.relationship(name).is_some() {
                Error::new(
                    ErrorKind::Usage,
                    "query-feature-unsupported",
                    format!(
                        "{self} navigates the relationship {name}, which this build does not read through"
                    ),
                )
            } else {
                unknown(name)
            });
        };
        match members.next() {
            None => Ok(member),
            Some(beyond) => Err(unknown(&format!("{name}.{beyond}"))),
        }
    }

    /// The member of `entity` the path names at the queried position, which
    /// an operation reading `reading` of it addresses.
    pub(crate) fn field(
        &self,
        entity: EntityMetadata<'_>,
        reading: Reading,
    ) -> Result<MemberPosition, Error> {
        let member = self.resolve(entity)?;
        let attribute = entity.member(member);
        let refused =
            |code, why: &str| Err(Error::new(ErrorKind::Usage, code, format!("{self} {why}")));
        match reading {
            Reading::Nullness if attribute.nullable() => Ok(member),
            Reading::Nullness => refused(
                "null-check-non-nullable-member",
                "is never null, so a null check of it is fixed by the model",
            ),
            _ if attribute.multiplicity() == Multiplicity::Many => refused(
                "scalar-collection-unquantified",
                "is a scalar collection, whose elements only a quantifier reaches",
            ),
            Reading::Text if attribute.neutral_type() != NeutralType::String => refused(
                "string-predicate-non-string-member",
                "is not a string, which a string operator reads",
            ),
            Reading::Value | Reading::Text => Ok(member),
        }
    }
}

/// What an operation reads of the field its subject names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reading {
    /// One scalar value, which a comparison, a range, a membership or a
    /// Sort Key reads.
    Value,
    /// One string, which a string operator reads.
    Text,
    /// Whether the field holds a value, which a null check reads.
    Nullness,
}

impl fmt::Display for Path {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.anchor {
            Anchor::BoundElement => return formatter.write_str("the bound scalar element"),
            Anchor::QueriedEntity(entity) => write!(formatter, "{entity}.")?,
            Anchor::BoundObject | Anchor::EnclosingScope => {}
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
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum PredicateShape {
    Constant(bool),
    Compare(Comparison, MemberPosition),
    /// Two binds: the lower bound, then the upper.
    Between(MemberPosition),
    NullCheck {
        member: MemberPosition,
        is_null: bool,
    },
    /// One pattern bind, then the escape character's where `escaped`.
    Match {
        member: MemberPosition,
        negated: bool,
        case_insensitive: bool,
        escaped: bool,
    },
    /// One array bind of the operands.
    Membership {
        member: MemberPosition,
        negated: bool,
    },
    And(Arc<[PredicateShape]>),
    Or(Arc<[PredicateShape]>),
    Not(Arc<PredicateShape>),
    Group(Arc<PredicateShape>),
}

/// The character an affix pattern escapes its literal text's wildcards
/// with, which the statement binds beside it.
pub(crate) const ESCAPE: &str = "\\";

impl Predicate {
    /// The predicate resolved at the queried position of `entity`: its
    /// shape, with each value it binds pushed onto `binds` in the shape's
    /// bind order.
    pub(crate) fn resolve(
        self,
        entity: EntityMetadata<'_>,
        binds: &mut Vec<Bind>,
    ) -> Result<PredicateShape, Error> {
        Ok(match self {
            Self::Constant(constant) => PredicateShape::Constant(constant),
            Self::Compare {
                operator,
                subject,
                operand,
            } => {
                let member = subject.field(entity, Reading::Value)?;
                binds.push(Bind::Scalar(operand.value(entity, member, &subject)?));
                PredicateShape::Compare(operator, member)
            }
            Self::Between {
                subject,
                lower,
                upper,
            } => {
                let member = subject.field(entity, Reading::Value)?;
                let lower = lower.value(entity, member, &subject)?;
                let upper = upper.value(entity, member, &subject)?;
                if lower.ordering(&upper) == Some(Ordering::Greater) {
                    return Err(Error::new(
                        ErrorKind::Usage,
                        "between-bounds-inverted",
                        format!("{subject} is ranged from a lower bound above its upper bound"),
                    ));
                }
                binds.extend([Bind::Scalar(lower), Bind::Scalar(upper)]);
                PredicateShape::Between(member)
            }
            Self::NullCheck { subject, is_null } => PredicateShape::NullCheck {
                member: subject.field(entity, Reading::Nullness)?,
                is_null,
            },
            Self::Match {
                operator,
                subject,
                pattern,
                case_insensitive,
            } => {
                let member = subject.field(entity, Reading::Text)?;
                let (pattern, escaped) = bound_pattern(operator, &pattern, case_insensitive);
                binds.push(Bind::Scalar(Value::String(pattern)));
                if escaped {
                    binds.push(Bind::Scalar(Value::String(ESCAPE.to_owned())));
                }
                PredicateShape::Match {
                    member,
                    negated: operator == StringMatch::NotLike,
                    case_insensitive,
                    escaped,
                }
            }
            Self::Membership {
                subject,
                operands,
                negated,
            } => {
                let member = subject.field(entity, Reading::Value)?;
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
                binds.push(Bind::Array(entity.member(member).neutral_type(), values));
                PredicateShape::Membership { member, negated }
            }
            Self::And(operands) => PredicateShape::And(resolve_each(operands, entity, binds)?),
            Self::Or(operands) => PredicateShape::Or(resolve_each(operands, entity, binds)?),
            Self::Not(operand) => PredicateShape::Not(Arc::new(operand.resolve(entity, binds)?)),
            Self::Group(operand) => {
                PredicateShape::Group(Arc::new(operand.resolve(entity, binds)?))
            }
        })
    }
}

fn resolve_each(
    operands: Vec<Predicate>,
    entity: EntityMetadata<'_>,
    binds: &mut Vec<Bind>,
) -> Result<Arc<[PredicateShape]>, Error> {
    operands
        .into_iter()
        .map(|operand| operand.resolve(entity, binds))
        .collect()
}

/// The pattern a string operator binds, and whether it escapes a wildcard:
/// `like` and `notLike` bind their pattern as written, and an affix
/// operator escapes its text's wildcards and the escape character, folds it
/// to lower case where the match ignores case, and wraps it in wildcards.
fn bound_pattern(operator: StringMatch, text: &str, case_insensitive: bool) -> (String, bool) {
    let affixed = |text: &str| {
        let escaped: String = text
            .chars()
            .flat_map(|character| {
                let wildcard = matches!(character, '\\' | '%' | '_');
                wildcard.then_some('\\').into_iter().chain([character])
            })
            .collect();
        let pattern = match operator {
            StringMatch::StartsWith => format!("{escaped}%"),
            StringMatch::EndsWith => format!("%{escaped}"),
            _ => format!("%{escaped}%"),
        };
        (pattern, escaped.len() != text.len())
    };
    match operator {
        StringMatch::Like | StringMatch::NotLike => (text.to_owned(), false),
        _ if case_insensitive => affixed(&text.to_lowercase()),
        _ => affixed(text),
    }
}

#[cfg(test)]
mod tests;
