//! Predicate: the canonical tree every query surface builds, and its
//! resolution against the scope it selects in.

use std::borrow::Cow;
use std::cmp::Ordering;
use std::fmt;
use std::mem;
use std::sync::Arc;

use crate::error::{Error, ErrorKind};
use crate::inheritance::{Narrowing, ResolvedSelection, SubtypeSelection, covering, resolve};
use crate::model::{
    DocumentShape, EntityId, EntityIdentity, EntityLookup, EntityMetadata, FieldForm,
    FieldMetadata, FieldPosition, FieldShape, Multiplicity, RelationshipMetadata,
};
use crate::relationship::RelationshipNavigation;
use crate::value::{NeutralType, Value};
use crate::wire::{LiteralRefusal, ScalarInput, orders_as_text};

mod canonical;

pub use canonical::DocumentPath;

/// Which objects a query selects, as the canonical document's nodes state it.
#[derive(Debug, Clone, PartialEq)]
pub enum Predicate {
    /// `true` selects every object and `false` none.
    Constant(bool),
    Compare {
        operator: Comparison,
        subject: FieldPath,
        operand: ScalarInput,
    },
    /// `between`: the subject lies in the inclusive range.
    Between {
        subject: FieldPath,
        lower: ScalarInput,
        upper: ScalarInput,
    },
    /// `isNull`, or `isNotNull` where `is_null` is false.
    NullCheck {
        subject: FieldPath,
        is_null: bool,
    },
    /// A string operator: `pattern` is the pattern itself for `like` and
    /// `notLike`, and literal text for the affix operators. It minds case
    /// where its author does not say.
    Match {
        operator: StringMatch,
        subject: FieldPath,
        pattern: String,
        case_insensitive: Option<bool>,
    },
    /// `in`, or `notIn` where `negated`: the subject equals one of the
    /// operands.
    Membership {
        subject: FieldPath,
        operands: Vec<ScalarInput>,
        negated: bool,
    },
    And(Vec<Predicate>),
    Or(Vec<Predicate>),
    Not(Box<Predicate>),
    /// An explicit nesting, which keeps its operand one term.
    Group(Box<Predicate>),
    /// `any`, `all` or `none` over the collection at `path`: a to-many
    /// relationship, a scalar collection or a `many` value object, each of
    /// whose elements `condition` reads; bare, the collection's occupancy.
    /// `all` always states its condition.
    Quantified {
        quantifier: Quantifier,
        path: FieldPath,
        condition: Option<Box<Predicate>>,
    },
    /// `exists`, or `notExists` where `negated`: the single value object or
    /// the to-one relationship at `path` is present, a related entity that
    /// makes `condition` true where it states one, which a value object's
    /// presence never does.
    Presence {
        path: FieldPath,
        condition: Option<Box<Predicate>>,
        negated: bool,
    },
    /// `narrow`: the active position, or the to-one target `path` reaches
    /// from it, is one of the concretes `selection` resolves to, and
    /// `operand`, read over that narrower position, holds.
    Narrow {
        path: Option<FieldPath>,
        selection: SubtypeSelection,
        operand: Box<Predicate>,
    },
}

/// What a quantifier asks of the elements its condition reads.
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
pub enum PredicateNodeKind {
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
const NODE_KEYS: [(&str, PredicateNodeKind); 28] = [
    ("true", PredicateNodeKind::Constant(true)),
    ("false", PredicateNodeKind::Constant(false)),
    ("eq", PredicateNodeKind::Compare(Comparison::Eq)),
    ("notEq", PredicateNodeKind::Compare(Comparison::NotEq)),
    (
        "greaterThan",
        PredicateNodeKind::Compare(Comparison::GreaterThan),
    ),
    (
        "greaterThanEquals",
        PredicateNodeKind::Compare(Comparison::GreaterThanEquals),
    ),
    ("lessThan", PredicateNodeKind::Compare(Comparison::LessThan)),
    (
        "lessThanEquals",
        PredicateNodeKind::Compare(Comparison::LessThanEquals),
    ),
    ("between", PredicateNodeKind::Between),
    ("isNull", PredicateNodeKind::NullCheck { is_null: true }),
    ("isNotNull", PredicateNodeKind::NullCheck { is_null: false }),
    ("like", PredicateNodeKind::Match(StringMatch::Like)),
    ("notLike", PredicateNodeKind::Match(StringMatch::NotLike)),
    (
        "startsWith",
        PredicateNodeKind::Match(StringMatch::StartsWith),
    ),
    ("endsWith", PredicateNodeKind::Match(StringMatch::EndsWith)),
    ("contains", PredicateNodeKind::Match(StringMatch::Contains)),
    ("in", PredicateNodeKind::Membership { negated: false }),
    ("notIn", PredicateNodeKind::Membership { negated: true }),
    ("and", PredicateNodeKind::And),
    ("or", PredicateNodeKind::Or),
    ("not", PredicateNodeKind::Not),
    ("group", PredicateNodeKind::Group),
    ("any", PredicateNodeKind::Quantified(Quantifier::Any)),
    ("all", PredicateNodeKind::Quantified(Quantifier::All)),
    ("none", PredicateNodeKind::Quantified(Quantifier::None)),
    ("exists", PredicateNodeKind::Presence { negated: false }),
    ("notExists", PredicateNodeKind::Presence { negated: true }),
    ("narrow", PredicateNodeKind::Narrow),
];

impl PredicateNodeKind {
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
pub struct FieldPath {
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

impl FieldPath {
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

    /// What the path names from `position`: the to-one relationships it
    /// follows, the entity they reach, and the relationship or field it ends
    /// on there, a field of a value object's document or of the element the
    /// scope binds among them.
    fn walk<'m>(&self, position: &PredicateScope<'m>) -> Result<Walked<'m>, Error> {
        let start = self.anchored(position)?;
        let mut walked = Walked {
            named: start.identity(),
            navigations: Vec::new(),
            entity: start,
            field: None,
            path: Vec::new(),
            ending: Ending::Entity,
        };
        if let Some(element) = position.element {
            walked.ending = match element {
                Element::Object(shape) => Ending::Document(shape),
                Element::Scalar(neutral_type) => Ending::Scalar {
                    neutral_type,
                    nullable: false,
                    many: false,
                },
            };
        }
        for (at, name) in self.fields.iter().enumerate() {
            walked.ending = match walked.ending {
                Ending::Entity => self.entity_segment(&mut walked, name, at)?,
                Ending::Document(document) | Ending::Documents(document) => {
                    if matches!(walked.ending, Ending::Documents(_)) {
                        return Err(self.crosses_many(&walked.path));
                    }
                    let Some(field) = document
                        .position(name)
                        .map(|index| &document.fields()[index])
                    else {
                        return Err(self.unknown_in_document(name));
                    };
                    walked.path.push(name.as_ref().into());
                    Ending::of(field)
                }
                Ending::Relationship(relationship) => {
                    let navigation = relationship.navigation();
                    if navigation.to_many() {
                        return Err(self.crosses_many(&walked.path));
                    }
                    walked.navigations.push(navigation);
                    walked.entity = relationship.target();
                    self.entity_segment(&mut walked, name, at)?
                }
                Ending::Scalar { .. } => {
                    return Err(Error::new(
                        ErrorKind::Usage,
                        "path-unknown-member",
                        format!("{self} continues past a scalar at {name}"),
                    ));
                }
            };
        }
        Ok(walked)
    }

    /// What `name`, the field at `at` of the path, names of the entity the
    /// path has reached.
    fn entity_segment<'m>(
        &self,
        walked: &mut Walked<'m>,
        name: &str,
        at: usize,
    ) -> Result<Ending<'m>, Error> {
        let entity = walked.entity;
        let (declaring, ending) = if let Some(relationship) = entity.relationship(name) {
            let declaring = relationship.entity().identity();
            (declaring, Ending::Relationship(relationship))
        } else {
            let Some(field) = entity.any_field_named(name) else {
                return Err(self.unknown(entity, name, at == 0));
            };
            walked.field = Some(field);
            match entity.field_at(field) {
                FieldMetadata::Attribute(attribute) => (
                    attribute.entity(),
                    Ending::Scalar {
                        neutral_type: attribute.neutral_type(),
                        nullable: attribute.nullable(),
                        many: attribute.multiplicity() == Multiplicity::Many,
                    },
                ),
                FieldMetadata::ValueObject(value_object) => (
                    value_object.entity(),
                    Ending::of(entity.value_object_shape(value_object)),
                ),
            }
        };
        if at == 0 && !matches!(self.anchor, Anchor::QueriedEntity(_)) {
            walked.named = declaring;
        }
        Ok(ending)
    }

    /// The entity the path's first field belongs to at `position`:
    /// the entity an Entity-qualified path names, which must cover every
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
        match (&self.anchor, position.element) {
            (Anchor::BoundObject, _) if position.queried => outside(format!(
                "{self} is a relative path, which no scope binds at the queried position"
            )),
            (Anchor::BoundObject | Anchor::EnclosingScope, Some(Element::Scalar(_))) => outside(
                format!("{self} names a field, and the scalar element a quantifier binds has none"),
            ),
            (Anchor::BoundElement, Some(Element::Scalar(_)))
            | (Anchor::EnclosingScope | Anchor::BoundObject, _) => Ok(entity),
            (Anchor::BoundElement, _) => outside(
                "an operation without a path reads the scalar element a quantifier binds, \
                 and none encloses it"
                    .to_owned(),
            ),
            (Anchor::QueriedEntity(_), _) if !position.queried => outside(format!(
                "{self} is Entity-qualified, and the scope a quantifier or a match binds reads \
                 paths relative to its element"
            )),
            (Anchor::QueriedEntity(name), _) => match entity.lookup_entity(name) {
                EntityLookup::Found(named) if named.id() == entity.id() => Ok(named),
                EntityLookup::Found(named)
                    if named.family_root().id() != entity.family_root().id() =>
                {
                    Err(Error::new(
                        ErrorKind::Usage,
                        "attribute-outside-active-position",
                        format!(
                            "{self} names {}, which shares no inheritance family with the active \
                             position {}",
                            named.identity(),
                            entity.identity()
                        ),
                    ))
                }
                EntityLookup::Found(named) if position.covered_by(named) => Ok(named),
                EntityLookup::Found(named) => Err(Error::new(
                    ErrorKind::Usage,
                    "subtype-attribute-outside-narrow-scope",
                    format!(
                        "{self} names {}, which does not cover every concrete subtype the active \
                         position {} selects",
                        named.identity(),
                        entity.identity()
                    ),
                )),
                EntityLookup::Ambiguous => Err(Error::new(
                    ErrorKind::Usage,
                    "reference-ambiguous-entity-name",
                    format!("{self} spells {name}, which entities of several namespaces share"),
                )),
                EntityLookup::Unknown => Err(Error::new(
                    ErrorKind::Usage,
                    "entity-not-in-model",
                    format!("the model holds no entity {name}, which {self} names"),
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
                    member.attribute(name).is_some()
                        || member.relationship(name).is_some()
                        || member.value_object(name).is_some()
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

    fn unknown_in_document(&self, name: &str) -> Error {
        Error::new(
            ErrorKind::Usage,
            "path-unknown-member",
            format!("{self} follows {name}, which the value object declares no field of"),
        )
    }

    fn crosses_many(&self, before: &[Box<str>]) -> Error {
        let crossed = before
            .last()
            .map_or_else(String::new, |name| format!(" {name}"));
        Error::new(
            ErrorKind::Usage,
            "path-crosses-many",
            format!(
                "{self} continues past the collection{crossed}, which only a quantifier crosses"
            ),
        )
    }

    /// The element a quantifier over `ending`, which the path reaches,
    /// binds.
    fn element_of<'m>(&self, ending: Ending<'m>) -> Result<Element<'m>, Error> {
        match ending {
            Ending::Scalar {
                neutral_type,
                many: true,
                ..
            } => Ok(Element::Scalar(neutral_type)),
            Ending::Documents(shape) => Ok(Element::Object(shape)),
            _ => Err(self.mismatched("names no collection, which a quantifier ranges over")),
        }
    }

    fn mismatched(&self, why: &str) -> Error {
        Error::new(
            ErrorKind::Usage,
            "path-target-kind-mismatch",
            format!("{self} {why}"),
        )
    }

    /// The scalar the path names from `position`, which an operation
    /// reading `read` of it addresses.
    pub(crate) fn subject_at<'m>(
        &self,
        position: &PredicateScope<'m>,
        read: SubjectRead,
    ) -> Result<Addressed<'m>, Error> {
        let walked = self.walk(position)?;
        let Ending::Scalar {
            neutral_type,
            nullable,
            many,
        } = walked.ending
        else {
            return Err(match walked.ending {
                Ending::Relationship(_) => {
                    self.mismatched("names a relationship, and the operation reads a field")
                }
                _ => self.mismatched("names a value object, and the operation reads a field"),
            });
        };
        let refused =
            |code, why: &str| Err(Error::new(ErrorKind::Usage, code, format!("{self} {why}")));
        // A null check reads a collection as a whole; every other operation
        // reads one value.
        match read {
            SubjectRead::Nullness if !nullable => refused(
                "null-check-non-nullable-member",
                "is never null, so a null check of it is fixed by the model",
            ),
            SubjectRead::Value | SubjectRead::Text if many => refused(
                "scalar-collection-unquantified",
                "is a scalar collection, whose elements only a quantifier reaches",
            ),
            SubjectRead::Text if neutral_type != NeutralType::String => refused(
                "string-predicate-non-string-member",
                "is not a string, which a string operator reads",
            ),
            SubjectRead::Value | SubjectRead::Text | SubjectRead::Nullness => Ok(Addressed {
                neutral_type,
                walked,
            }),
        }
    }

    /// The relationship the path, `walked`, names, which reaches many where
    /// `to_many`.
    fn relationship<'m>(&self, walked: Walked<'m>, to_many: bool) -> Result<Followed<'m>, Error> {
        let Ending::Relationship(relationship) = walked.ending else {
            return Err(self.mismatched("names a field, and the operation follows a relationship"));
        };
        let navigation = relationship.navigation();
        if navigation.to_many() != to_many {
            return Err(self.mismatched(&format!(
                "names a relationship reaching {}, and the operation follows one reaching {}",
                if navigation.to_many() { "many" } else { "one" },
                if to_many { "many" } else { "one" },
            )));
        }
        Ok((walked.navigations, navigation, relationship.target()))
    }
}

impl FieldPath {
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

/// What a path names from the scope it is read in: the entity its canonical
/// spelling is qualified by at the queried position, which is the one its
/// author named and otherwise the one declaring its first field, the to-one
/// relationships it follows, the entity they reach, the field of that
/// entity it reads, none where it reads the element its scope binds, the
/// names it follows into that field's or element's document, and what it
/// ends on.
struct Walked<'m> {
    named: &'m EntityIdentity,
    navigations: Vec<RelationshipNavigation>,
    entity: EntityMetadata<'m>,
    field: Option<FieldPosition>,
    path: Vec<Box<str>>,
    ending: Ending<'m>,
}

/// The relationship a path names: the to-one relationships before it, its
/// direction, and the entity it reaches.
type Followed<'m> = (
    Vec<RelationshipNavigation>,
    RelationshipNavigation,
    EntityMetadata<'m>,
);

/// What a path has reached.
#[derive(Clone, Copy)]
enum Ending<'m> {
    /// The entity it starts from, before its first field.
    Entity,
    Relationship(RelationshipMetadata<'m>),
    /// A scalar, or with `many` a scalar collection, which is never null.
    Scalar {
        neutral_type: NeutralType,
        nullable: bool,
        many: bool,
    },
    /// A single value object, of this shape.
    Document(&'m DocumentShape),
    /// A `many` value object, whose elements are of this shape.
    Documents(&'m DocumentShape),
}

impl<'m> Ending<'m> {
    fn of(field: &'m FieldShape) -> Self {
        match field.form() {
            FieldForm::Scalar(neutral_type) => Self::Scalar {
                neutral_type: *neutral_type,
                nullable: field.nullable(),
                many: false,
            },
            FieldForm::Scalars(neutral_type) => Self::Scalar {
                neutral_type: *neutral_type,
                nullable: false,
                many: true,
            },
            FieldForm::Document(document) => Self::Document(document),
            FieldForm::Documents(document) => Self::Documents(document),
        }
    }
}

impl Walked<'_> {
    /// The value the path names, from the row its navigations reach or the
    /// element its scope binds.
    fn reference(self) -> ValueReference {
        let base = match self.field {
            Some(position) => ReferenceBase::Field(FieldReference {
                row: navigated_row(self.navigations),
                owner: self.entity.id(),
                position,
            }),
            None => ReferenceBase::Element,
        };
        ValueReference {
            base,
            path: self.path.into(),
        }
    }
}

/// The scalar an operation reads, and the declared type it reads it in.
pub(crate) struct Addressed<'m> {
    pub(crate) neutral_type: NeutralType,
    walked: Walked<'m>,
}

impl<'m> Addressed<'m> {
    /// The attribute of the entity it reads, where it reads one of its own
    /// rows' attributes rather than a value object's field or an element.
    pub(crate) fn attribute(&self) -> Option<(EntityMetadata<'m>, FieldPosition)> {
        let field = self.walked.field.filter(|_| self.walked.path.is_empty())?;
        self.walked
            .entity
            .attribute_at(field)
            .map(|_| (self.walked.entity, field))
    }

    /// The entity its path's canonical spelling names at the queried
    /// position.
    pub(crate) fn named(&self) -> &'m EntityIdentity {
        self.walked.named
    }

    /// Whether it reads through a relationship.
    pub(crate) fn navigates(&self) -> bool {
        !self.walked.navigations.is_empty()
    }

    fn subject(self) -> Subject {
        Subject {
            neutral_type: self.neutral_type,
            reference: self.walked.reference(),
        }
    }
}

/// Where a predicate's operations read: the active position, whether that
/// is the queried position or a scope a quantifier or a match binds, the
/// concretes it selects, and the element a quantifier over a collection a
/// document holds binds, where it binds one.
#[derive(Clone)]
pub(crate) struct PredicateScope<'m> {
    /// The entity whose fields the scope's paths name: the most specific
    /// one at or above every concrete it selects.
    entity: EntityMetadata<'m>,
    concretes: Arc<[EntityId]>,
    queried: bool,
    element: Option<Element<'m>>,
}

/// The element a quantifier over a document's collection binds.
#[derive(Clone, Copy)]
enum Element<'m> {
    /// A value object of this shape.
    Object(&'m DocumentShape),
    /// A scalar of this type.
    Scalar(NeutralType),
}

impl<'m> PredicateScope<'m> {
    /// The queried position over `entity`, selecting `concretes`.
    pub(crate) fn queried(entity: EntityMetadata<'m>, concretes: Arc<[EntityId]>) -> Self {
        Self {
            entity: covering(entity, &concretes),
            concretes,
            queried: true,
            element: None,
        }
    }

    /// The scope a quantifier or a match binds over `entity`, selecting
    /// `concretes`.
    fn bound(entity: EntityMetadata<'m>, concretes: Arc<[EntityId]>) -> Self {
        Self {
            entity: covering(entity, &concretes),
            concretes,
            queried: false,
            element: None,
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

    /// The scope a quantifier over a document's collection binds to each of
    /// its elements, inside this one.
    fn binding(&self, element: Element<'m>) -> Self {
        Self {
            queried: false,
            element: Some(element),
            ..self.clone()
        }
    }

    /// The same scope, narrowed to `concretes`.
    fn narrowed(&self, concretes: Arc<[EntityId]>) -> Self {
        Self {
            entity: covering(self.entity, &concretes),
            concretes,
            queried: self.queried,
            element: self.element,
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
pub(crate) enum SubjectRead {
    /// One scalar value, which a comparison, a range, a membership or a
    /// Sort Key reads.
    Value,
    /// One string, which a string operator reads.
    Text,
    /// Whether the field holds a value, which a null check reads.
    Nullness,
}

impl fmt::Display for FieldPath {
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
pub fn is_entity_name(text: &str) -> bool {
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

/// The value `operand` gives a field of `declared` type, which `subject`
/// names: a value stated from Rust is refused as `operand-invalid`, and a
/// document's literal as core refuses a serialized one.
fn compared(
    operand: ScalarInput,
    declared: NeutralType,
    subject: &FieldPath,
) -> Result<Value, Error> {
    let refusal = |code: &'static str, why: &dyn fmt::Display| {
        Error::new(
            ErrorKind::Usage,
            code,
            format!("{subject} is compared with {why}"),
        )
    };
    match operand {
        ScalarInput::Value(value) => {
            let float = matches!(value, Value::Float32(_) | Value::Float64(_));
            ScalarInput::Value(value)
                .admitted_as(declared)
                .map_err(|refused| {
                    let why = match refused {
                        LiteralRefusal::OutOfSpace if float => "a float that is not finite",
                        LiteralRefusal::OutOfSpace => "a value outside its declared type",
                        LiteralRefusal::TypeMismatch | LiteralRefusal::Noncanonical => {
                            "a value of another type"
                        }
                    };
                    refusal("operand-invalid", &why)
                })
        }
        ScalarInput::Literal(literal) => {
            let spelled = format!("{literal:?}");
            ScalarInput::Literal(literal)
                .admitted_as(declared)
                .map_err(|refused| {
                    refusal(
                        refused.code(),
                        &format_args!("a literal {spelled}: {refused}"),
                    )
                })
        }
    }
}

/// A predicate resolved at one scope's row, as its statement reads it: the
/// to-one relationships its scope joins and shares, the quantifiers it
/// evaluates once per row of a join's target, then the predicate's shape.
/// It holds what the statement's text depends on and no operand value.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct JoinedPredicate {
    pub(crate) joins: Arc<[SharedJoin]>,
    pub(crate) results: Arc<[OwnerResults]>,
    pub(crate) predicate: PredicateShape,
}

impl JoinedPredicate {
    /// `predicate`, read with no join of its own.
    pub(crate) fn unjoined(predicate: PredicateShape) -> Self {
        Self {
            joins: Arc::new([]),
            results: Arc::new([]),
            predicate,
        }
    }
}

/// A to-one relationship a scope's row, or an earlier join of it, joins,
/// and which every operation reaching that row through it shares.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct SharedJoin {
    /// The earlier join it continues from, or the scope's own row.
    pub(crate) from: Option<usize>,
    pub(crate) navigation: RelationshipNavigation,
}

/// The quantifiers over collections a join's target holds that a scope
/// evaluates once per row of the target's table rather than once per row
/// of the scope: each is evaluated at the target's row, and the scope reads
/// its result.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct OwnerResults {
    /// The join whose target holds the collections.
    pub(crate) join: usize,
    pub(crate) cells: Arc<[OwnerCell]>,
}

/// One quantifier an owner's results evaluate: the quantifier, read at the
/// owner's row, and the place of its first operand among its scope's.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct OwnerCell {
    pub(crate) operand: usize,
    pub(crate) quantifier: PredicateShape,
}

/// A row an operation reads, by how it is reached from its scope's row.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum NavigatedRow {
    /// The scope's row itself.
    Scope,
    /// The row a join of its scope reaches.
    Joined(usize),
    /// The row a correlated scalar subquery per navigation reaches, from the
    /// scope's row or, confined to it, from the row a join reaches.
    Navigations {
        from: Option<usize>,
        navigations: Arc<[RelationshipNavigation]>,
    },
}

/// A field an operation reads, of the row it reaches.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct FieldReference {
    pub(crate) row: NavigatedRow,
    /// The entity whose fields `position` indexes: the reached row's
    /// position, or an entity covering every concrete it selects.
    pub(crate) owner: EntityId,
    pub(crate) position: FieldPosition,
}

/// Where an operation reads its value, or a quantifier its collection: a
/// field of the row it reaches or the element its quantifier binds, then
/// the names it follows into the document there.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct ValueReference {
    pub(crate) base: ReferenceBase,
    pub(crate) path: Arc<[Box<str>]>,
}

/// What a reference starts from.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum ReferenceBase {
    Field(FieldReference),
    /// The element the innermost quantifier enclosing the operation binds.
    Element,
}

impl ValueReference {
    /// The field it reads of the row it reaches; none for an element.
    pub(crate) fn field(&self) -> Option<&FieldReference> {
        match &self.base {
            ReferenceBase::Field(field) => Some(field),
            ReferenceBase::Element => None,
        }
    }

    /// Whether it reads a value a document holds: a value object's field,
    /// an element's, or a field a row's shared document holds, of the entity
    /// `entity` finds by its identifier.
    pub(crate) fn resident<'m>(&self, entity: impl FnOnce(EntityId) -> EntityMetadata<'m>) -> bool {
        match &self.base {
            _ if !self.path.is_empty() => true,
            ReferenceBase::Element => true,
            ReferenceBase::Field(field) => entity(field.owner).document_resident(field.position),
        }
    }
}

impl Subject {
    /// Whether reading it converts a document's stored text to its declared
    /// type, which fails where the text spells no value of it.
    pub(crate) fn converts<'m>(&self, entity: impl FnOnce(EntityId) -> EntityMetadata<'m>) -> bool {
        !orders_as_text(self.neutral_type) && self.reference.resident(entity)
    }
}

/// The scalar an operation reads: the value `reference` names, of its
/// declared type.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct Subject {
    pub(crate) reference: ValueReference,
    pub(crate) neutral_type: NeutralType,
}

/// What a resolved predicate's SQL depends on: its nodes, the fields they
/// read and the relationships they reach them through, and no operand value.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum PredicateShape {
    Constant(bool),
    Compare(Comparison, Subject),
    /// Two binds: the lower bound, then the upper.
    Between(Subject),
    NullCheck {
        subject: Subject,
        is_null: bool,
    },
    /// One pattern bind, then the escape character's where `escaped`.
    Match {
        subject: Subject,
        negated: bool,
        case_insensitive: bool,
        escaped: bool,
    },
    /// One array bind of the operands.
    Membership {
        subject: Subject,
        negated: bool,
    },
    /// A membership of no operands, which binds nothing.
    EmptyMembership {
        subject: Subject,
        negated: bool,
    },
    And(Arc<[PredicateShape]>),
    Or(Arc<[PredicateShape]>),
    Not(Arc<PredicateShape>),
    Group(Arc<PredicateShape>),
    /// A quantifier over the to-many relationship `navigation` of `row`,
    /// whose condition reads each related row: of the concretes a narrowing
    /// of its whole condition selects, where `candidates` names them, and
    /// otherwise of every concrete of the target.
    Quantified {
        quantifier: Quantifier,
        row: NavigatedRow,
        navigation: RelationshipNavigation,
        candidates: Option<Arc<[EntityId]>>,
        condition: Option<Arc<JoinedPredicate>>,
    },
    /// A quantifier over the collection a document holds at `collection`,
    /// whose condition reads each element. Where `contained`, an `any` or a
    /// `none` whose condition is equalities alone, each of a different
    /// field of the element, it binds one document instead, the element
    /// they describe, and tests whether the collection contains it.
    Elements {
        quantifier: Quantifier,
        collection: ValueReference,
        condition: Option<Arc<PredicateShape>>,
        contained: bool,
    },
    /// A presence test of the to-one relationship `navigation` of `row`,
    /// read from the scope's join of that target where `joined` names one.
    Presence {
        row: NavigatedRow,
        navigation: RelationshipNavigation,
        condition: Option<Arc<JoinedPredicate>>,
        negated: bool,
        joined: Option<usize>,
    },
    /// A presence test, or with `negated` an absence test, of the single
    /// value object `reference` names: one binding the document kind it tests
    /// for.
    Occupied {
        reference: ValueReference,
        negated: bool,
    },
    /// The result of the quantifier `quantifier` its scope's owner results
    /// at `results` evaluate in their cell at `cell`, which binds `operands`
    /// where the owner results are written.
    OwnerResult {
        results: usize,
        cell: usize,
        quantifier: Quantifier,
        operands: usize,
    },
    /// The scope's row is one of `concretes`, and `operand` holds of it.
    Narrow {
        concretes: Arc<[EntityId]>,
        operand: Arc<PredicateShape>,
    },
    /// The to-one target `row`, of the entity `target`, is present and one
    /// of `concretes`, and `condition`, read at that target where it states
    /// one, holds of it.
    TargetNarrow {
        row: NavigatedRow,
        target: EntityId,
        concretes: Arc<[EntityId]>,
        condition: Option<Arc<JoinedPredicate>>,
    },
}

impl PredicateShape {
    /// How many operands it binds, each where its text writes it.
    pub(crate) fn operands(&self) -> usize {
        match self {
            Self::Constant(_)
            | Self::NullCheck { .. }
            | Self::EmptyMembership { .. }
            | Self::Occupied { .. } => 0,
            Self::Compare(..)
            | Self::Membership { .. }
            | Self::Elements {
                contained: true, ..
            } => 1,
            Self::Between(_) => 2,
            Self::Match { escaped, .. } => 1 + usize::from(*escaped),
            Self::And(operands) | Self::Or(operands) => operands.iter().map(Self::operands).sum(),
            Self::Not(operand) | Self::Group(operand) | Self::Narrow { operand, .. } => {
                operand.operands()
            }
            Self::Elements { condition, .. } => condition.as_ref().map_or(0, |c| c.operands()),
            Self::OwnerResult { operands, .. } => *operands,
            Self::Quantified { condition, .. }
            | Self::Presence { condition, .. }
            | Self::TargetNarrow { condition, .. } => condition
                .as_ref()
                .map_or(0, |condition| condition.predicate.operands()),
        }
    }
}

/// The character an affix pattern escapes its literal text's wildcards
/// with, which the statement binds beside it.
pub(crate) const ESCAPE: &str = "\\";

/// What resolving a query gathers beside its shapes: each value its
/// statement binds, in bind order.
#[derive(Default)]
pub(crate) struct Resolution {
    pub(crate) binds: Vec<OperandValue>,
    /// Whether each clause is left as its canonical document states it,
    /// where a read leaves its query as authored.
    pub(crate) respells: bool,
}

impl Resolution {
    /// The value `operand` gives a field of `declared` type, which `subject`
    /// names, left in the operand's place where the query is respelled.
    fn admitted(
        &self,
        operand: &mut ScalarInput,
        declared: NeutralType,
        subject: &FieldPath,
    ) -> Result<Value, Error> {
        let stated = mem::replace(operand, ScalarInput::Value(Value::Null));
        let value = compared(stated, declared, subject)?;
        if self.respells {
            *operand = ScalarInput::Value(value.clone());
        }
        Ok(value)
    }
}

/// What one of a predicate's placeholders binds: a value, the elements of
/// an array, whose type the placeholder's cast spells, or the element a
/// containment's document describes.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum OperandValue {
    Scalar(Value),
    Array(Vec<Value>),
    /// The one element of a collection a containment binds, by its leaves.
    Element(Box<[Leaf]>),
}

/// One value an element holds: its path into the element, empty for a
/// scalar element, and the value.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Leaf {
    pub(crate) path: Arc<[Box<str>]>,
    pub(crate) value: Value,
}

impl OperandValue {
    /// The values bound: the one, or the array's; none for an element.
    pub(crate) fn values(&self) -> &[Value] {
        match self {
            Self::Scalar(value) => std::slice::from_ref(value),
            Self::Array(values) => values,
            Self::Element(_) => &[],
        }
    }
}

/// The row `navigations` lead to from the scope's row.
fn navigated_row(navigations: Vec<RelationshipNavigation>) -> NavigatedRow {
    if navigations.is_empty() {
        NavigatedRow::Scope
    } else {
        NavigatedRow::Navigations {
            from: None,
            navigations: navigations.into(),
        }
    }
}

impl Predicate {
    /// The predicate resolved at `position`, unjoined: its shape, with each
    /// value it binds pushed onto the resolution in the shape's bind order,
    /// and where the resolution respells its query, each name and literal
    /// replaced by its canonical spelling.
    pub(crate) fn resolve(
        &mut self,
        position: &PredicateScope<'_>,
        resolution: &mut Resolution,
    ) -> Result<PredicateShape, Error> {
        Ok(match self {
            Self::Constant(constant) => PredicateShape::Constant(*constant),
            Self::Compare {
                operator,
                subject,
                operand,
            } => {
                let addressed = subject.subject_at(position, SubjectRead::Value)?;
                let value = resolution.admitted(operand, addressed.neutral_type, subject)?;
                resolution.binds.push(OperandValue::Scalar(value));
                resolution.respell_path(subject, addressed.named(), position);
                PredicateShape::Compare(*operator, addressed.subject())
            }
            Self::Between {
                subject,
                lower,
                upper,
            } => between(subject, lower, upper, position, resolution)?,
            Self::NullCheck { subject, is_null } => {
                let addressed = subject.subject_at(position, SubjectRead::Nullness)?;
                resolution.respell_path(subject, addressed.named(), position);
                PredicateShape::NullCheck {
                    subject: addressed.subject(),
                    is_null: *is_null,
                }
            }
            Self::Match {
                operator,
                subject,
                pattern,
                case_insensitive,
            } => {
                let addressed = subject.subject_at(position, SubjectRead::Text)?;
                let escaped = bind_pattern(*operator, pattern, resolution);
                resolution.respell_path(subject, addressed.named(), position);
                PredicateShape::Match {
                    subject: addressed.subject(),
                    negated: *operator == StringMatch::NotLike,
                    case_insensitive: case_insensitive.unwrap_or(false),
                    escaped,
                }
            }
            Self::Membership {
                subject,
                operands,
                negated,
            } => membership(subject, operands, *negated, position, resolution)?,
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
                path,
                condition,
            } => {
                let condition = condition.as_deref_mut();
                quantified(*quantifier, path, condition, position, resolution)?
            }
            Self::Presence {
                path,
                condition,
                negated,
            } => {
                let condition = condition.as_deref_mut();
                presence(path, condition, *negated, position, resolution)?
            }
            Self::Narrow {
                path,
                selection,
                operand,
            } => narrow(path.as_mut(), selection, operand, position, resolution)?,
        })
    }
}

/// The range `lower` to `upper` of the field `subject` names, whose bounds
/// are in order.
fn between(
    subject: &mut FieldPath,
    lower: &mut ScalarInput,
    upper: &mut ScalarInput,
    position: &PredicateScope<'_>,
    resolution: &mut Resolution,
) -> Result<PredicateShape, Error> {
    let addressed = subject.subject_at(position, SubjectRead::Value)?;
    let lower = resolution.admitted(lower, addressed.neutral_type, subject)?;
    let upper = resolution.admitted(upper, addressed.neutral_type, subject)?;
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
    resolution.respell_path(subject, addressed.named(), position);
    Ok(PredicateShape::Between(addressed.subject()))
}

/// Binds the pattern `operator` reads `text` as, and the escape character
/// beside it where it escapes a wildcard, which it answers.
fn bind_pattern(operator: StringMatch, text: &str, resolution: &mut Resolution) -> bool {
    let (pattern, escaped) = bound_pattern(operator, text);
    let escape = escaped.then(|| ESCAPE.to_owned());
    let bound = [Some(pattern), escape].into_iter().flatten();
    resolution
        .binds
        .extend(bound.map(|text| OperandValue::Scalar(Value::String(text))));
    escaped
}

/// A narrowing of the active position, or with `path` of the to-one target
/// it reaches, to `selection`, where `operand` holds.
fn narrow(
    path: Option<&mut FieldPath>,
    selection: &mut SubtypeSelection,
    operand: &mut Predicate,
    position: &PredicateScope<'_>,
    resolution: &mut Resolution,
) -> Result<PredicateShape, Error> {
    let Some(path) = path else {
        if position.element.is_some() {
            return Err(Error::new(
                ErrorKind::Usage,
                "predicate-subject-outside-scope",
                "a narrowing without a path narrows an entity, and the element a quantifier \
                 binds is none",
            ));
        }
        let narrowing = if position.queried {
            Narrowing::Position
        } else {
            Narrowing::RelationshipTarget
        };
        let ResolvedSelection {
            alternatives,
            concretes,
        } = resolve(selection, position.entity, &position.concretes, narrowing)?;
        resolution.respell_selection(selection, &alternatives);
        let operand = operand.resolve(&position.narrowed(Arc::clone(&concretes)), resolution)?;
        return Ok(PredicateShape::Narrow {
            concretes,
            operand: Arc::new(operand),
        });
    };
    let walked = path.walk(position)?;
    let named = walked.named;
    let (mut navigations, navigation, target) = path.relationship(walked, false)?;
    resolution.respell_path(path, named, position);
    let concretes = narrowed_target(selection, target, resolution)?;
    navigations.push(navigation);
    let row = navigated_row(navigations);
    let condition = narrowed_condition(operand, target, &concretes, resolution)?;
    Ok(PredicateShape::TargetNarrow {
        row,
        target: target.id(),
        concretes,
        condition,
    })
}

/// The concretes `selection` narrows the related entity `target` to.
fn narrowed_target(
    selection: &mut SubtypeSelection,
    target: EntityMetadata<'_>,
    resolution: &Resolution,
) -> Result<Arc<[EntityId]>, Error> {
    let active: Arc<[EntityId]> = target.concretes().map(|concrete| concrete.id()).collect();
    let resolved = resolve(selection, target, &active, Narrowing::RelationshipTarget)?;
    resolution.respell_selection(selection, &resolved.alternatives);
    Ok(resolved.concretes)
}

/// `operand` resolved in the scope a narrowing of the related entity
/// `target` to `concretes` binds; none where it holds of every target.
fn narrowed_condition(
    operand: &mut Predicate,
    target: EntityMetadata<'_>,
    concretes: &Arc<[EntityId]>,
    resolution: &mut Resolution,
) -> Result<Option<Arc<JoinedPredicate>>, Error> {
    if *operand == Predicate::Constant(true) {
        return Ok(None);
    }
    let scope = PredicateScope::bound(target, Arc::clone(concretes));
    let condition = operand.resolve(&scope, resolution)?;
    Ok(Some(Arc::new(JoinedPredicate::unjoined(condition))))
}

/// A quantifier over the collection `path` names: a to-many relationship,
/// or a collection a document holds.
fn quantified(
    quantifier: Quantifier,
    path: &mut FieldPath,
    condition: Option<&mut Predicate>,
    position: &PredicateScope<'_>,
    resolution: &mut Resolution,
) -> Result<PredicateShape, Error> {
    let walked = path.walk(position)?;
    let named = walked.named;
    // `all` always states its condition; the bare one asks nothing of an element.
    let mut bare = Predicate::Constant(true);
    let condition = condition.or_else(|| (quantifier == Quantifier::All).then_some(&mut bare));
    if matches!(walked.ending, Ending::Relationship(_)) {
        let followed = path.relationship(walked, true)?;
        resolution.respell_path(path, named, position);
        return related(quantifier, followed, condition, resolution);
    }
    let element = path.element_of(walked.ending)?;
    resolution.respell_path(path, named, position);
    let scope = position.binding(element);
    let bound_before = resolution.binds.len();
    let condition = condition
        .map(|condition| condition.resolve(&scope, resolution))
        .transpose()?;
    let candidate = (quantifier != Quantifier::All)
        .then(|| {
            condition
                .as_ref()
                .and_then(|c| candidate(c, &resolution.binds[bound_before..]))
        })
        .flatten();
    let contained = candidate.is_some();
    if let Some(candidate) = candidate {
        resolution.binds.truncate(bound_before);
        resolution.binds.push(OperandValue::Element(candidate));
    }
    Ok(PredicateShape::Elements {
        quantifier,
        collection: walked.reference(),
        condition: condition.map(Arc::new),
        contained,
    })
}

/// The element `condition`, resolved over an element with `binds` its
/// operands, describes where it is equalities alone, each of a different
/// field of the element, or of a scalar element itself: the one element a
/// collection contains exactly where one of its elements makes `condition`
/// true.
fn candidate(condition: &PredicateShape, binds: &[OperandValue]) -> Option<Box<[Leaf]>> {
    let equalities = match condition {
        PredicateShape::Compare(..) => std::slice::from_ref(condition),
        PredicateShape::And(operands) => operands,
        _ => return None,
    };
    let leaves: Box<[Leaf]> = equalities
        .iter()
        .zip(binds)
        .map(|(equality, bind)| match (equality, bind) {
            (PredicateShape::Compare(Comparison::Eq, subject), OperandValue::Scalar(value))
                if subject.reference.base == ReferenceBase::Element =>
            {
                Some(Leaf {
                    path: Arc::clone(&subject.reference.path),
                    value: value.clone(),
                })
            }
            _ => None,
        })
        .collect::<Option<_>>()?;
    let distinct = leaves
        .iter()
        .enumerate()
        .all(|(at, leaf)| leaves[..at].iter().all(|earlier| earlier.path != leaf.path));
    (distinct && leaves.len() == binds.len()).then_some(leaves)
}

/// A quantifier over the to-many relationship a path followed. An `any` or a
/// `none` whose whole condition narrows the element ranges over the
/// concretes that narrowing selects alone, and tests its operand.
fn related(
    quantifier: Quantifier,
    (navigations, navigation, target): Followed<'_>,
    condition: Option<&mut Predicate>,
    resolution: &mut Resolution,
) -> Result<PredicateShape, Error> {
    let row = navigated_row(navigations);
    let (candidates, condition) = match condition {
        Some(Predicate::Narrow {
            path: None,
            selection,
            operand,
        }) if quantifier != Quantifier::All => {
            let concretes = narrowed_target(selection, target, resolution)?;
            let condition = narrowed_condition(operand, target, &concretes, resolution)?;
            (Some(concretes), condition)
        }
        condition => (None, bound(condition, target, resolution)?),
    };
    Ok(PredicateShape::Quantified {
        quantifier,
        row,
        navigation,
        candidates,
        condition,
    })
}

/// A membership of the field `subject` names in `operands`, bound as one
/// array of the field's type unless it is empty.
fn membership(
    subject: &mut FieldPath,
    operands: &mut [ScalarInput],
    negated: bool,
    position: &PredicateScope<'_>,
    resolution: &mut Resolution,
) -> Result<PredicateShape, Error> {
    let addressed = subject.subject_at(position, SubjectRead::Value)?;
    let values = operands
        .iter_mut()
        .map(|operand| resolution.admitted(operand, addressed.neutral_type, subject))
        .collect::<Result<Vec<_>, _>>()?;
    resolution.respell_path(subject, addressed.named(), position);
    let subject = addressed.subject();
    if values.is_empty() {
        return Ok(PredicateShape::EmptyMembership { subject, negated });
    }
    resolution.binds.push(OperandValue::Array(values));
    Ok(PredicateShape::Membership { subject, negated })
}

/// A presence test of the single value object or the to-one relationship
/// `path` names.
fn presence(
    path: &mut FieldPath,
    condition: Option<&mut Predicate>,
    negated: bool,
    position: &PredicateScope<'_>,
    resolution: &mut Resolution,
) -> Result<PredicateShape, Error> {
    let walked = path.walk(position)?;
    let named = walked.named;
    match walked.ending {
        Ending::Relationship(_) => {}
        Ending::Document(_) if condition.is_some() => {
            return Err(path.mismatched(
                "names a value object, whose presence states no condition, and a match reads \
                 a related entity",
            ));
        }
        Ending::Document(_) => {
            resolution.respell_path(path, named, position);
            return Ok(PredicateShape::Occupied {
                reference: walked.reference(),
                negated,
            });
        }
        Ending::Entity | Ending::Scalar { .. } | Ending::Documents(_) => {
            return Err(path.mismatched(
                "names neither a single value object nor a to-one relationship, which a \
                 presence test reads",
            ));
        }
    }
    let (navigations, navigation, target) = path.relationship(walked, false)?;
    resolution.respell_path(path, named, position);
    Ok(PredicateShape::Presence {
        row: navigated_row(navigations),
        navigation,
        condition: bound(condition, target, resolution)?,
        negated,
        joined: None,
    })
}

/// `condition` resolved in the scope a quantifier or a match binds over
/// `target`, which the query reaches.
fn bound(
    condition: Option<&mut Predicate>,
    target: EntityMetadata<'_>,
    resolution: &mut Resolution,
) -> Result<Option<Arc<JoinedPredicate>>, Error> {
    condition
        .map(|condition| {
            condition
                .resolve(&PredicateScope::bound_whole(target), resolution)
                .map(|condition| Arc::new(JoinedPredicate::unjoined(condition)))
        })
        .transpose()
}

fn resolve_each(
    operands: &mut [Predicate],
    position: &PredicateScope<'_>,
    resolution: &mut Resolution,
) -> Result<Arc<[PredicateShape]>, Error> {
    operands
        .iter_mut()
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
