//! Predicate: the canonical tree every query surface builds, and its
//! resolution against the scope it selects in.

use std::borrow::Cow;
use std::cmp::Ordering;
use std::fmt;
use std::sync::Arc;

use crate::error::{Error, ErrorKind};
use crate::inheritance::{Narrowing, SubtypeSelection, covering, resolve};
use crate::model::{
    EntityId, EntityMetadata, FieldPosition, Multiplicity, RelationshipMetadata, Spelled,
};
use crate::neutral_type::NeutralType;
use crate::relationship::RelationshipNavigation;
use crate::supported::{filterable, unsupported};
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
    /// `any`, `all` or `none` over the to-many relationship at
    /// `relationship`, whose related entities `condition` reads: bare, the
    /// relationship's occupancy. `all` always states its condition.
    Quantified {
        quantifier: Quantifier,
        relationship: Path,
        condition: Option<Box<Predicate>>,
    },
    /// `exists`, or `notExists` where `negated`: the to-one relationship at
    /// `relationship` reaches an entity, one that makes `condition` true
    /// where it states one.
    Presence {
        relationship: Path,
        condition: Option<Box<Predicate>>,
        negated: bool,
    },
    /// `narrow`: the active position, or the to-one target `path` reaches
    /// from it, is one of the concretes `selection` resolves to, and
    /// `operand`, read over that narrower position, holds.
    Narrow {
        path: Option<Path>,
        selection: SubtypeSelection,
        operand: Box<Predicate>,
    },
}

/// What a quantifier asks of the related entities its condition reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Quantifier {
    Any,
    All,
    None,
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
    NullCheck {
        is_null: bool,
    },
    Match(StringMatch),
    Membership {
        negated: bool,
    },
    And,
    Or,
    Not,
    Group,
    Quantified(Quantifier),
    Presence {
        negated: bool,
    },
    /// `narrow`, a Subtype Selection of a polymorphic position.
    Narrow,
}

/// Each node kind's document key: the one table a document reader and a
/// message spell node kinds from.
const NODE_KEYS: [(&str, NodeKind); 28] = [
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
    ("any", NodeKind::Quantified(Quantifier::Any)),
    ("all", NodeKind::Quantified(Quantifier::All)),
    ("none", NodeKind::Quantified(Quantifier::None)),
    ("exists", NodeKind::Presence { negated: false }),
    ("notExists", NodeKind::Presence { negated: true }),
    ("narrow", NodeKind::Narrow),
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

/// A subject's path: the fields it follows from its anchor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Path {
    anchor: Anchor,
    fields: Vec<Cow<'static, str>>,
}

/// What a path's first field belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Anchor {
    /// A document's Entity-qualified path, legal at the queried position
    /// alone: the entity as the document spells it, bare or canonical.
    QueriedEntity(String),
    /// A document's relative path, legal only inside a scope a quantifier
    /// or a presence test binds.
    BoundObject,
    /// A document's omitted path, which reads the scalar element a
    /// scalar-collection quantifier binds and follows no field.
    BoundElement,
    /// A Typed token or a Wire builder's field name, which reads from
    /// whichever scope encloses it.
    EnclosingScope,
}

impl Path {
    /// The path a Typed token names: one field of the enclosing scope.
    #[must_use]
    pub fn field(name: &'static str) -> Self {
        Self {
            anchor: Anchor::EnclosingScope,
            fields: vec![Cow::Borrowed(name)],
        }
    }

    /// The path a Typed token under relationship tokens names: the
    /// relationships it follows from the enclosing scope, then its field.
    #[must_use]
    pub fn through(fields: impl IntoIterator<Item = &'static str>) -> Self {
        Self {
            anchor: Anchor::EnclosingScope,
            fields: fields.into_iter().map(Cow::Borrowed).collect(),
        }
    }

    /// The path a Wire builder names: one field of the enclosing scope.
    #[must_use]
    pub fn named(name: impl Into<String>) -> Self {
        Self {
            anchor: Anchor::EnclosingScope,
            fields: vec![Cow::Owned(name.into())],
        }
    }

    /// The subject of a document's operation that omits its path: the
    /// scalar element a scalar-collection quantifier binds.
    #[must_use]
    pub fn element() -> Self {
        Self {
            anchor: Anchor::BoundElement,
            fields: Vec::new(),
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
        let (anchor, fields) = match entity {
            Some(local) => {
                let (spelled, fields) = segments.split_at(local + 1);
                (spells_entity(spelled) && !fields.is_empty()).then_some(())?;
                (Anchor::QueriedEntity(spelled.join(".")), fields)
            }
            None => (Anchor::BoundObject, &segments[..]),
        };
        fields
            .iter()
            .all(|field| is_identifier(field))
            .then(|| Self {
                anchor,
                fields: fields
                    .iter()
                    .map(|field| Cow::Owned((*field).to_owned()))
                    .collect(),
            })
    }

    /// An attribute reference as a document spells one: an Entity, bare or
    /// canonical, and one field of it. `None` for any other text.
    #[must_use]
    pub fn parse_attribute(text: &str) -> Option<Self> {
        Self::parse(text).filter(|path| {
            matches!(path.anchor, Anchor::QueriedEntity(_)) && path.fields.len() == 1
        })
    }

    /// The to-one relationships the path follows from `position`, the
    /// entity they reach, and the name of the field it ends on there.
    fn walk<'m>(&self, position: &PredicateScope<'m>) -> Result<Walked<'m, '_>, Error> {
        let start = self.anchored(position)?;
        let (last, crossed) = self
            .fields
            .split_last()
            .map_or(("", &[][..]), |(last, crossed)| (last.as_ref(), crossed));
        let mut entity = start;
        let mut navigations = Vec::with_capacity(crossed.len());
        for name in crossed {
            let Some(relationship) = entity.relationship(name) else {
                return Err(if entity.value_object(name).is_some() {
                    unsupported(entity)
                } else {
                    self.unknown(entity, name, navigations.is_empty())
                });
            };
            let navigation = relationship.navigation();
            if navigation.to_many() {
                return Err(Error::new(
                    ErrorKind::Usage,
                    "path-crosses-many",
                    format!(
                        "{self} continues past the to-many relationship {name}, which only a \
                         quantifier crosses"
                    ),
                ));
            }
            navigations.push(navigation);
            entity = relationship.target();
        }
        Ok(Walked {
            navigations,
            entity,
            last,
        })
    }

    /// The entity the path's first field belongs to at `position`:
    /// the entity an Entity-qualified path spells, which must cover every
    /// concrete the position selects, and otherwise the position's own.
    /// Refuses a path spelled for another scope than `position`.
    fn anchored<'m>(&self, position: &PredicateScope<'m>) -> Result<EntityMetadata<'m>, Error> {
        let outside = |why: String| {
            Err(Error::new(
                ErrorKind::Usage,
                "predicate-subject-outside-scope",
                why,
            ))
        };
        let entity = position.entity;
        match &self.anchor {
            Anchor::BoundObject if position.queried => outside(format!(
                "{self} is a relative path, which no scope binds at the queried position"
            )),
            Anchor::EnclosingScope | Anchor::BoundObject => Ok(entity),
            Anchor::BoundElement => outside(
                "an operation without a path reads the scalar element a quantifier binds, \
                 and none encloses it"
                    .to_owned(),
            ),
            Anchor::QueriedEntity(_) if !position.queried => outside(format!(
                "{self} is Entity-qualified, and the scope a quantifier or a match binds reads \
                 paths relative to {}",
                entity.identity()
            )),
            Anchor::QueriedEntity(spelling) => match entity.spelled(spelling) {
                Spelled::One(spelled) if spelled.id() == entity.id() => Ok(spelled),
                Spelled::One(spelled)
                    if spelled.family_root().id() != entity.family_root().id() =>
                {
                    Err(Error::new(
                        ErrorKind::Usage,
                        "attribute-outside-active-position",
                        format!(
                            "{self} names {}, which shares no inheritance family with the active \
                             position {}",
                            spelled.identity(),
                            entity.identity()
                        ),
                    ))
                }
                Spelled::One(spelled) if position.covered_by(spelled) => Ok(spelled),
                Spelled::One(spelled) => Err(Error::new(
                    ErrorKind::Usage,
                    "subtype-attribute-outside-narrow-scope",
                    format!(
                        "{self} names {}, which does not cover every concrete subtype the active \
                         position {} selects",
                        spelled.identity(),
                        entity.identity()
                    ),
                )),
                Spelled::Ambiguous => Err(Error::new(
                    ErrorKind::Usage,
                    "reference-ambiguous-entity-name",
                    format!("{self} spells {spelling}, which entities of several namespaces share"),
                )),
                Spelled::Unknown => Err(Error::new(
                    ErrorKind::Usage,
                    "entity-not-in-model",
                    format!("the model holds no entity {spelling}, which {self} names"),
                )),
            },
        }
    }

    /// The refusal of `name`, which `entity` has as no field the path can
    /// follow: where the path's first field is read at the active
    /// position, one a subtype outside its selection declares is out of
    /// its narrowing's scope.
    fn unknown(&self, entity: EntityMetadata<'_>, name: &str, first: bool) -> Error {
        let declared_below = first
            && entity.placement().is_some_and(|placement| {
                placement.family().any(|member| {
                    member.attribute(name).is_some() || member.relationship(name).is_some()
                })
            });
        if declared_below {
            return Error::new(
                ErrorKind::Usage,
                "subtype-attribute-outside-narrow-scope",
                format!(
                    "{self} follows {name}, which a subtype declares that does not cover every \
                     concrete subtype the active position {} selects",
                    entity.identity()
                ),
            );
        }
        Error::new(
            ErrorKind::Usage,
            "path-unknown-member",
            format!(
                "{self} follows {name}, which {} has as no field the path can follow",
                entity.identity()
            ),
        )
    }

    fn mismatched(&self, why: &str) -> Error {
        Error::new(
            ErrorKind::Usage,
            "path-target-kind-mismatch",
            format!("{self} {why}"),
        )
    }

    /// The field the path names from `position`, which an operation reading
    /// `reading` of it addresses.
    pub(crate) fn subject_at<'m>(
        &self,
        position: &PredicateScope<'m>,
        reading: Reading,
    ) -> Result<Subject<'m>, Error> {
        let Walked {
            navigations,
            entity,
            last,
        } = self.walk(position)?;
        let Some(position) = entity.field_named(last) else {
            return Err(if entity.value_object(last).is_some() {
                unsupported(entity)
            } else if entity.relationship(last).is_some() {
                self.mismatched("names a relationship, and the operation reads a field")
            } else {
                self.unknown(entity, last, navigations.is_empty())
            });
        };
        filterable(entity, position)?;
        let attribute = entity.field(position);
        let refused =
            |code, why: &str| Err(Error::new(ErrorKind::Usage, code, format!("{self} {why}")));
        let subject = Subject {
            navigations,
            entity,
            position,
        };
        match reading {
            Reading::Nullness if attribute.nullable() => Ok(subject),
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
            Reading::Value | Reading::Text => Ok(subject),
        }
    }

    /// The relationship the path names from `position`: the to-one
    /// relationships before it, its direction, and the entity it reaches,
    /// which reaches many where `to_many`.
    fn relationship<'m>(
        &self,
        position: &PredicateScope<'m>,
        to_many: bool,
    ) -> Result<
        (
            Vec<RelationshipNavigation>,
            RelationshipNavigation,
            EntityMetadata<'m>,
        ),
        Error,
    > {
        let Walked {
            navigations,
            entity,
            last,
        } = self.walk(position)?;
        let addressed = if to_many {
            "a quantifier ranges over a collection"
        } else {
            "a presence test reads a to-one relationship"
        };
        let Some(relationship) = entity.relationship(last) else {
            return Err(match entity.attribute(last) {
                Some(attribute) if to_many && attribute.multiplicity() == Multiplicity::Many => {
                    unsupported(entity)
                }
                Some(_) => self.mismatched(&format!("names a field, and {addressed}")),
                None if entity.value_object(last).is_some() => unsupported(entity),
                None => self.unknown(entity, last, navigations.is_empty()),
            });
        };
        let navigation = relationship.navigation();
        if navigation.to_many() != to_many {
            return Err(self.mismatched(&format!(
                "names a relationship reaching {}, and {addressed}",
                if navigation.to_many() { "many" } else { "one" }
            )));
        }
        Ok((navigations, navigation, relationship.target()))
    }
}

impl Path {
    /// The relationship this segment of an Include Path names from
    /// `source`, the position the path has reached.
    pub(crate) fn segment<'m>(
        &self,
        source: &PredicateScope<'m>,
    ) -> Result<RelationshipMetadata<'m>, Error> {
        let source = self.anchored(source)?;
        let name = match self.fields.as_slice() {
            [name] => name.as_ref(),
            _ => return Err(self.mismatched("is no single relationship an Include Path follows")),
        };
        source.relationship(name).ok_or_else(|| {
            if source.value_object(name).is_some() {
                Error::new(
                    ErrorKind::Usage,
                    "deep-fetch-value-object-segment",
                    format!("{self} names a value object, which an Include Path cannot follow"),
                )
            } else if source.attribute(name).is_some() {
                self.mismatched("names a field, and an Include Path follows relationships")
            } else {
                self.unknown(source, name, true)
            }
        })
    }
}

/// What a path follows from the scope it is read in.
struct Walked<'m, 'p> {
    navigations: Vec<RelationshipNavigation>,
    entity: EntityMetadata<'m>,
    last: &'p str,
}

/// The field an operation reads: the field of the entity its to-one
/// navigations reach from the operation's scope, at `position`.
pub(crate) struct Subject<'m> {
    pub(crate) navigations: Vec<RelationshipNavigation>,
    pub(crate) entity: EntityMetadata<'m>,
    pub(crate) position: FieldPosition,
}

/// Where a predicate's operations read: the active position, whether that
/// is the queried position or a scope a quantifier or a match binds, and
/// the concretes it selects.
#[derive(Clone)]
pub(crate) struct PredicateScope<'m> {
    /// The entity whose fields the scope's paths name: the most specific
    /// one at or above every concrete it selects.
    entity: EntityMetadata<'m>,
    concretes: Arc<[EntityId]>,
    queried: bool,
}

impl<'m> PredicateScope<'m> {
    /// The queried position over `entity`, selecting `concretes`.
    pub(crate) fn queried(entity: EntityMetadata<'m>, concretes: Arc<[EntityId]>) -> Self {
        Self {
            entity: covering(entity, &concretes),
            concretes,
            queried: true,
        }
    }

    /// The scope a quantifier or a match binds over `entity`, selecting
    /// `concretes`.
    fn bound(entity: EntityMetadata<'m>, concretes: Arc<[EntityId]>) -> Self {
        Self {
            entity: covering(entity, &concretes),
            concretes,
            queried: false,
        }
    }

    /// The scope a quantifier or a match binds over every concrete at or
    /// below `entity`.
    fn bound_whole(entity: EntityMetadata<'m>) -> Self {
        Self::bound(
            entity,
            entity.concretes().map(|concrete| concrete.id()).collect(),
        )
    }

    /// The same scope, narrowed to `concretes`.
    fn narrowed(&self, concretes: Arc<[EntityId]>) -> Self {
        Self {
            entity: covering(self.entity, &concretes),
            concretes,
            queried: self.queried,
        }
    }

    /// Whether every concrete the scope selects is at or below `entity`.
    fn covered_by(&self, entity: EntityMetadata<'_>) -> bool {
        self.concretes
            .iter()
            .all(|&concrete| entity.concretes().any(|held| held.id() == concrete))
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
        formatter.write_str(&self.fields.join("."))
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
    /// field's type.
    Managed(Value),
    /// A document's literal, decoded by the field's type.
    Serialized(Literal),
}

impl Operand {
    /// The value the operand gives the field at `field`, which `subject`
    /// names.
    fn value(
        self,
        entity: EntityMetadata<'_>,
        field: FieldPosition,
        subject: &Path,
    ) -> Result<Value, Error> {
        let declared = entity.field(field).neutral_type();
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

/// A predicate resolved at one scope's row, as its statement reads it: the
/// to-one relationships its scope joins and shares, then the predicate's
/// shape. It holds what the statement's text depends on and no operand
/// value.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct JoinedPredicate {
    pub(crate) joins: Arc<[Join]>,
    pub(crate) predicate: PredicateShape,
}

impl JoinedPredicate {
    /// `predicate`, read with no join of its own.
    pub(crate) fn unjoined(predicate: PredicateShape) -> Self {
        Self {
            joins: Arc::new([]),
            predicate,
        }
    }
}

/// A to-one relationship a scope's row, or an earlier join of it, joins,
/// and which every operation reaching that row through it shares.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Join {
    /// The earlier join it continues from, or the scope's own row.
    pub(crate) from: Option<usize>,
    pub(crate) navigation: RelationshipNavigation,
}

/// How an operation reaches the row it reads from its scope's row.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum Reach {
    /// It reads the scope's row itself.
    Row,
    /// It reads the row a join of its scope reaches.
    Joined(usize),
    /// It reads through a correlated scalar subquery per navigation, from the
    /// scope's row or, confined to it, from the row a join reaches.
    Navigations {
        from: Option<usize>,
        navigations: Arc<[RelationshipNavigation]>,
    },
}

/// The field of the row an operation reaches that it reads.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct Field {
    pub(crate) reach: Reach,
    /// The entity whose attributes `position` indexes: the reached row's
    /// position, or an entity covering every concrete it selects.
    pub(crate) owner: EntityId,
    pub(crate) position: FieldPosition,
}

/// What a resolved predicate's SQL depends on: its nodes, the fields they
/// read and the relationships they reach them through, and no operand value.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum PredicateShape {
    Constant(bool),
    Compare(Comparison, Field),
    /// Two binds: the lower bound, then the upper.
    Between(Field),
    NullCheck {
        field: Field,
        is_null: bool,
    },
    /// One pattern bind, then the escape character's where `escaped`.
    Match {
        field: Field,
        negated: bool,
        case_insensitive: bool,
        escaped: bool,
    },
    /// One array bind of the operands.
    Membership {
        field: Field,
        negated: bool,
    },
    /// A membership of no operands, which binds nothing.
    EmptyMembership {
        field: Field,
        negated: bool,
    },
    And(Arc<[PredicateShape]>),
    Or(Arc<[PredicateShape]>),
    Not(Arc<PredicateShape>),
    Group(Arc<PredicateShape>),
    /// A quantifier over the to-many relationship `navigation` of the row
    /// `reach` reaches, whose condition reads each related row: of the
    /// concretes a narrowing of its whole condition selects, where
    /// `candidates` names them, and otherwise of every concrete of the
    /// target.
    Quantified {
        quantifier: Quantifier,
        reach: Reach,
        navigation: RelationshipNavigation,
        candidates: Option<Arc<[EntityId]>>,
        condition: Option<Arc<JoinedPredicate>>,
    },
    /// A presence test of the to-one relationship `navigation` of the row
    /// `reach` reaches, read from the scope's join of that target where
    /// `joined` names one.
    Presence {
        reach: Reach,
        navigation: RelationshipNavigation,
        condition: Option<Arc<JoinedPredicate>>,
        negated: bool,
        joined: Option<usize>,
    },
    /// The scope's row is one of `concretes`, and `operand` holds of it.
    Narrow {
        concretes: Arc<[EntityId]>,
        operand: Arc<PredicateShape>,
    },
    /// The to-one target, an entity `target`, the navigations of `reach`
    /// lead to is present and one of `concretes`, and `condition`, read at
    /// that target where it states one, holds of it.
    TargetNarrow {
        reach: Reach,
        target: EntityId,
        concretes: Arc<[EntityId]>,
        condition: Option<Arc<JoinedPredicate>>,
    },
}

/// The character an affix pattern escapes its literal text's wildcards
/// with, which the statement binds beside it.
pub(crate) const ESCAPE: &str = "\\";

/// What resolving a query gathers beside its shapes: each value its
/// statement binds, in bind order, and each entity it reaches through a
/// relationship.
#[derive(Default)]
pub(crate) struct Resolution {
    pub(crate) binds: Vec<OperandValue>,
    pub(crate) reached: Vec<EntityId>,
}

/// What one of a predicate's placeholders binds: a value, or the elements
/// of an array, whose type the placeholder's cast spells.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum OperandValue {
    Scalar(Value),
    Array(Vec<Value>),
}

impl OperandValue {
    /// The values bound: the one, or the array's.
    pub(crate) fn values(&self) -> &[Value] {
        match self {
            Self::Scalar(value) => std::slice::from_ref(value),
            Self::Array(values) => values,
        }
    }
}

impl Resolution {
    /// How an operation reaches the row `navigations` lead to, each of whose
    /// targets the query reaches.
    fn reach(&mut self, navigations: Vec<RelationshipNavigation>) -> Reach {
        self.reached.extend(
            navigations
                .iter()
                .map(|navigation| navigation.target_entity()),
        );
        if navigations.is_empty() {
            Reach::Row
        } else {
            Reach::Navigations {
                from: None,
                navigations: navigations.into(),
            }
        }
    }

    fn field(&mut self, subject: Subject<'_>) -> Field {
        Field {
            reach: self.reach(subject.navigations),
            owner: subject.entity.id(),
            position: subject.position,
        }
    }
}

impl Predicate {
    /// The predicate resolved at `position`, unjoined: its shape, with each
    /// value it binds pushed onto the resolution in the shape's bind order.
    pub(crate) fn resolve(
        self,
        position: &PredicateScope<'_>,
        resolution: &mut Resolution,
    ) -> Result<PredicateShape, Error> {
        Ok(match self {
            Self::Constant(constant) => PredicateShape::Constant(constant),
            Self::Compare {
                operator,
                subject,
                operand,
            } => {
                let field = subject.subject_at(position, Reading::Value)?;
                let value = operand.value(field.entity, field.position, &subject)?;
                resolution.binds.push(OperandValue::Scalar(value));
                PredicateShape::Compare(operator, resolution.field(field))
            }
            Self::Between {
                subject,
                lower,
                upper,
            } => {
                let field = subject.subject_at(position, Reading::Value)?;
                let lower = lower.value(field.entity, field.position, &subject)?;
                let upper = upper.value(field.entity, field.position, &subject)?;
                if lower.ordering(&upper) == Some(Ordering::Greater) {
                    return Err(Error::new(
                        ErrorKind::Usage,
                        "between-bounds-inverted",
                        format!("{subject} is ranged from a lower bound above its upper bound"),
                    ));
                }
                resolution
                    .binds
                    .extend([OperandValue::Scalar(lower), OperandValue::Scalar(upper)]);
                PredicateShape::Between(resolution.field(field))
            }
            Self::NullCheck { subject, is_null } => PredicateShape::NullCheck {
                field: resolution.field(subject.subject_at(position, Reading::Nullness)?),
                is_null,
            },
            Self::Match {
                operator,
                subject,
                pattern,
                case_insensitive,
            } => {
                let field = subject.subject_at(position, Reading::Text)?;
                let (pattern, escaped) = bound_pattern(operator, &pattern);
                resolution
                    .binds
                    .push(OperandValue::Scalar(Value::String(pattern)));
                if escaped {
                    resolution
                        .binds
                        .push(OperandValue::Scalar(Value::String(ESCAPE.to_owned())));
                }
                PredicateShape::Match {
                    field: resolution.field(field),
                    negated: operator == StringMatch::NotLike,
                    case_insensitive,
                    escaped,
                }
            }
            Self::Membership {
                subject,
                operands,
                negated,
            } => membership(&subject, operands, negated, position, resolution)?,
            Self::And(operands) => {
                PredicateShape::And(resolve_each(operands, position, resolution)?)
            }
            Self::Or(operands) => PredicateShape::Or(resolve_each(operands, position, resolution)?),
            Self::Not(operand) => {
                PredicateShape::Not(Arc::new(operand.resolve(position, resolution)?))
            }
            Self::Group(operand) => {
                PredicateShape::Group(Arc::new(operand.resolve(position, resolution)?))
            }
            Self::Quantified {
                quantifier,
                relationship,
                condition,
            } => quantified(quantifier, &relationship, condition, position, resolution)?,
            Self::Presence {
                relationship,
                condition,
                negated,
            } => presence(&relationship, condition, negated, position, resolution)?,
            Self::Narrow {
                path,
                selection,
                operand,
            } => narrow(path.as_ref(), &selection, *operand, position, resolution)?,
        })
    }
}

/// A narrowing of the active position, or with `path` of the to-one target
/// it reaches, to `selection`, where `operand` holds.
fn narrow(
    path: Option<&Path>,
    selection: &SubtypeSelection,
    operand: Predicate,
    position: &PredicateScope<'_>,
    resolution: &mut Resolution,
) -> Result<PredicateShape, Error> {
    let Some(path) = path else {
        let narrowing = if position.queried {
            Narrowing::Position
        } else {
            Narrowing::RelationshipTarget
        };
        let concretes = resolve(selection, position.entity, &position.concretes, narrowing)?;
        let operand = operand.resolve(&position.narrowed(Arc::clone(&concretes)), resolution)?;
        return Ok(PredicateShape::Narrow {
            concretes,
            operand: Arc::new(operand),
        });
    };
    let (mut navigations, navigation, target) = path.relationship(position, false)?;
    let active: Arc<[EntityId]> = target.concretes().map(|concrete| concrete.id()).collect();
    let concretes = resolve(selection, target, &active, Narrowing::RelationshipTarget)?;
    navigations.push(navigation);
    let reach = resolution.reach(navigations);
    let condition = match operand {
        Predicate::Constant(true) => None,
        operand => Some(Arc::new(JoinedPredicate::unjoined(operand.resolve(
            &PredicateScope::bound(target, Arc::clone(&concretes)),
            resolution,
        )?))),
    };
    Ok(PredicateShape::TargetNarrow {
        reach,
        target: target.id(),
        concretes,
        condition,
    })
}

/// A quantifier over the to-many relationship `relationship` names. An
/// `any` or a `none` whose whole condition narrows the element ranges over
/// the concretes that narrowing selects alone, and tests its operand.
fn quantified(
    quantifier: Quantifier,
    relationship: &Path,
    condition: Option<Box<Predicate>>,
    position: &PredicateScope<'_>,
    resolution: &mut Resolution,
) -> Result<PredicateShape, Error> {
    let (navigations, navigation, target) = relationship.relationship(position, true)?;
    let reach = resolution.reach(navigations);
    if quantifier != Quantifier::All
        && let Some(narrow) = condition.as_deref()
        && let Predicate::Narrow {
            path: None,
            selection,
            operand,
        } = narrow
    {
        let active: Arc<[EntityId]> = target.concretes().map(|concrete| concrete.id()).collect();
        let concretes = resolve(selection, target, &active, Narrowing::RelationshipTarget)?;
        resolution.reached.push(target.id());
        let condition = match operand.as_ref() {
            Predicate::Constant(true) => None,
            operand => Some(Arc::new(JoinedPredicate::unjoined(
                operand.clone().resolve(
                    &PredicateScope::bound(target, Arc::clone(&concretes)),
                    resolution,
                )?,
            ))),
        };
        return Ok(PredicateShape::Quantified {
            quantifier,
            reach,
            navigation,
            candidates: Some(concretes),
            condition,
        });
    }
    // `all` always states its condition; the bare one asks nothing of an element.
    let condition = condition
        .or_else(|| (quantifier == Quantifier::All).then(|| Box::new(Predicate::Constant(true))));
    Ok(PredicateShape::Quantified {
        quantifier,
        reach,
        navigation,
        candidates: None,
        condition: bound(condition, target, resolution)?,
    })
}

/// A membership of the field `subject` names in `operands`, bound as one
/// array of the field's type unless it is empty.
fn membership(
    subject: &Path,
    operands: Vec<Operand>,
    negated: bool,
    position: &PredicateScope<'_>,
    resolution: &mut Resolution,
) -> Result<PredicateShape, Error> {
    let field = subject.subject_at(position, Reading::Value)?;
    if operands.is_empty() {
        return Ok(PredicateShape::EmptyMembership {
            field: resolution.field(field),
            negated,
        });
    }
    let values = operands
        .into_iter()
        .map(|operand| operand.value(field.entity, field.position, subject))
        .collect::<Result<_, _>>()?;
    resolution.binds.push(OperandValue::Array(values));
    Ok(PredicateShape::Membership {
        field: resolution.field(field),
        negated,
    })
}

/// A presence test of the to-one relationship `relationship` names.
fn presence(
    relationship: &Path,
    condition: Option<Box<Predicate>>,
    negated: bool,
    position: &PredicateScope<'_>,
    resolution: &mut Resolution,
) -> Result<PredicateShape, Error> {
    let (navigations, navigation, target) = relationship.relationship(position, false)?;
    Ok(PredicateShape::Presence {
        reach: resolution.reach(navigations),
        navigation,
        condition: bound(condition, target, resolution)?,
        negated,
        joined: None,
    })
}

/// `condition` resolved in the scope a quantifier or a match binds over
/// `target`, which the query reaches.
fn bound(
    condition: Option<Box<Predicate>>,
    target: EntityMetadata<'_>,
    resolution: &mut Resolution,
) -> Result<Option<Arc<JoinedPredicate>>, Error> {
    resolution.reached.push(target.id());
    condition
        .map(|condition| {
            condition
                .resolve(&PredicateScope::bound_whole(target), resolution)
                .map(|condition| Arc::new(JoinedPredicate::unjoined(condition)))
        })
        .transpose()
}

fn resolve_each(
    operands: Vec<Predicate>,
    position: &PredicateScope<'_>,
    resolution: &mut Resolution,
) -> Result<Arc<[PredicateShape]>, Error> {
    operands
        .into_iter()
        .map(|operand| operand.resolve(position, resolution))
        .collect()
}

/// The pattern a string operator binds, and whether it escapes a wildcard:
/// `like` and `notLike` bind their pattern as written, and an affix
/// operator escapes its text's wildcards and the escape character and wraps
/// it in wildcards. Neither is folded here where the match ignores case:
/// SQL `lower(?)` is the only fold, the one the subject receives too.
fn bound_pattern(operator: StringMatch, text: &str) -> (String, bool) {
    if matches!(operator, StringMatch::Like | StringMatch::NotLike) {
        return (text.to_owned(), false);
    }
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
}

#[cfg(test)]
mod tests;
