//! The query document reader, beside its writer: a canonical Object Query, as a serving request
//! or a compatibility case carries it, read into a [`WireQuery`].
//!
//! A document that is no well-formed Object Query fails as the
//! deserializer's own error. Everything the model decides, its entities,
//! paths, Subtype Selections and literals, is resolved when the query is
//! read; so are a Temporal Selection's instants, decoded as Timestamps. A
//! clause the document grammar admits and Parallax does not execute yet is
//! read, and the read refuses it.

use std::fmt;
use std::marker::PhantomData;

use parallax_core::{
    FieldPath, IncludePath, IncludeSegment, Literal, NullPlacement, ObjectQuery, Predicate,
    PredicateNodeKind, Quantifier, ScalarInput, SortDirection, SortKey, SubtypeSelection,
    TemporalSelections, is_entity_name,
};
use serde::de::value::MapAccessDeserializer;
use serde::de::{self, IgnoredAny, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};

use crate::read::WireQuery;

mod write;

impl<'de> Deserialize<'de> for WireQuery {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let Object(Document {
            target,
            predicate,
            narrow_to,
            temporal,
            order_by,
            limit,
            includes,
        }) = Object::deserialize(deserializer)?;
        Ok(Self::document(
            target,
            ObjectQuery {
                predicate: predicate.0,
                order_by: order_by.0,
                limit,
                narrow_to: narrow_to.map(|Selection(selection)| selection),
                includes: includes.into_iter().map(|Object(path)| path.0).collect(),
                temporal: temporal
                    .map_or_else(TemporalSelections::default, |Temporal(temporal)| temporal),
            },
        ))
    }
}

/// A structure a document spells as an object alone, never as the sequence
/// serde's derive also reads a struct from.
struct Object<T>(T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Object<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(ObjectVisitor(PhantomData))
    }
}

struct ObjectVisitor<T>(PhantomData<T>);

impl<'de, T: Deserialize<'de>> Visitor<'de> for ObjectVisitor<T> {
    type Value = Object<T>;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("an object")
    }

    fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Object<T>, A::Error> {
        T::deserialize(MapAccessDeserializer::new(map)).map(Object)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    #[serde(deserialize_with = "target")]
    target: String,
    predicate: PredicateNode,
    #[serde(rename = "narrowTo", default, deserialize_with = "present")]
    narrow_to: Option<Selection>,
    #[serde(default, deserialize_with = "present")]
    temporal: Option<Temporal>,
    #[serde(rename = "orderBy", default)]
    order_by: Keys,
    #[serde(default, deserialize_with = "limit")]
    limit: Option<u64>,
    #[serde(default)]
    includes: Vec<Object<Included>>,
}

/// One Include Path, which follows at least one relationship.
struct Included(IncludePath);

impl<'de> Deserialize<'de> for Included {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let Segments {
            applies_to,
            segments,
        } = Segments::deserialize(deserializer)?;
        if segments.is_empty() {
            return Err(de::Error::custom("an Include Path names no segment"));
        }
        Ok(Self(IncludePath {
            applies_to: applies_to.map(|Selection(selection)| selection),
            segments: segments
                .into_iter()
                .map(|Object(segment)| IncludeSegment {
                    relationship: segment.rel,
                    narrow_to: segment.narrow_to.map(|Selection(selection)| selection),
                })
                .collect(),
        }))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Segments {
    #[serde(rename = "appliesTo", default, deserialize_with = "present")]
    applies_to: Option<Selection>,
    segments: Vec<Object<Segment>>,
}

/// One segment of an Include Path: the relationship it follows, as an
/// Entity, bare or canonical, and one of its fields, and the Subtype
/// Selection it narrows the relationship's target to.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Segment {
    #[serde(deserialize_with = "relationship")]
    rel: FieldPath,
    #[serde(rename = "narrowTo", default, deserialize_with = "present")]
    narrow_to: Option<Selection>,
}

/// A Subtype Selection: Entities, bare or canonical, of which it names at
/// least one. Resolution refuses one it names twice.
struct Selection(SubtypeSelection);

impl<'de> Deserialize<'de> for Selection {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let entities = Vec::<String>::deserialize(deserializer)?;
        if entities.is_empty() {
            return Err(de::Error::custom("a Subtype Selection names no entity"));
        }
        if let Some(entity) = entities.iter().find(|entity| !is_entity_name(entity)) {
            return Err(de::Error::custom(format_args!(
                "`{entity}` is no entity name"
            )));
        }
        Ok(Self(SubtypeSelection {
            alternatives: entities,
        }))
    }
}

/// A `temporal` clause: one Temporal Selection for each dimension it names,
/// of which it names at least one.
struct Temporal(TemporalSelections<ScalarInput>);

impl<'de> Deserialize<'de> for Temporal {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let Object(Dimensions {
            valid_time,
            transaction_time,
        }) = Object::deserialize(deserializer)?;
        if valid_time.is_none() && transaction_time.is_none() {
            return Err(de::Error::custom(
                "a `temporal` clause selects in no dimension",
            ));
        }
        Ok(Self(TemporalSelections {
            valid: valid_time.map(|TemporalSelection(selection)| selection),
            tx: transaction_time.map(|TemporalSelection(selection)| selection),
        }))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Dimensions {
    #[serde(rename = "valid-time", default, deserialize_with = "present")]
    valid_time: Option<TemporalSelection>,
    #[serde(rename = "transaction-time", default, deserialize_with = "present")]
    transaction_time: Option<TemporalSelection>,
}

/// One dimension's Temporal Selection: a mapping of one key, `asOf`,
/// `asOfRange` or `history`, to its body. Its instants stay literals, which
/// the read decodes as Timestamps.
struct TemporalSelection(parallax_core::TemporalSelection<ScalarInput>);

impl<'de> Deserialize<'de> for TemporalSelection {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(TemporalSelectionVisitor)
    }
}

struct TemporalSelectionVisitor;

/// An instant a selection names, as the document spells it.
fn instant(spelled: String) -> ScalarInput {
    ScalarInput::Literal(Literal::String(spelled))
}

impl<'de> Visitor<'de> for TemporalSelectionVisitor {
    type Value = TemporalSelection;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a Temporal Selection: a mapping of one key, naming its kind")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut selection: A) -> Result<TemporalSelection, A::Error> {
        use parallax_core::TemporalSelection::{AsOf, History, Latest, Range};
        let key: String = selection
            .next_key()?
            .ok_or_else(|| de::Error::custom("a Temporal Selection names no kind"))?;
        let read = match key.as_str() {
            "asOf" => {
                let coordinate: String = selection.next_value()?;
                if coordinate.is_empty() || coordinate == "now" {
                    return Err(de::Error::custom(format_args!(
                        "`{coordinate}` is no temporal coordinate: `latest` or an instant"
                    )));
                }
                if coordinate == "latest" {
                    Latest
                } else {
                    AsOf(instant(coordinate))
                }
            }
            "asOfRange" => {
                let Object(Window { start, end }) = selection.next_value()?;
                if let Some(bound) = [&start, &end]
                    .into_iter()
                    .find(|bound| bound.is_empty() || *bound == "latest" || *bound == "now")
                {
                    return Err(de::Error::custom(format_args!(
                        "`{bound}` is no finite instant, which a range's bounds are"
                    )));
                }
                Range(instant(start), instant(end))
            }
            "history" => {
                selection.next_value::<Object<NoFields>>()?;
                History
            }
            other => {
                return Err(de::Error::unknown_variant(
                    other,
                    &["asOf", "asOfRange", "history"],
                ));
            }
        };
        match selection.next_key::<IgnoredAny>()? {
            Some(_) => Err(de::Error::custom(format_args!(
                "a Temporal Selection has one key, and `{key}` has a sibling"
            ))),
            None => Ok(TemporalSelection(read)),
        }
    }
}

/// The half-open window an `asOfRange` scans.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Window {
    start: String,
    end: String,
}

/// An `orderBy` clause: Sort Keys, of which an authored clause holds at
/// least one.
#[derive(Default)]
struct Keys(Vec<SortKey>);

impl<'de> Deserialize<'de> for Keys {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let keys = Vec::<Object<Key>>::deserialize(deserializer)?;
        if keys.is_empty() {
            return Err(de::Error::custom("an `orderBy` clause names no Sort Key"));
        }
        Ok(Self(keys.into_iter().map(|Object(Key(key))| key).collect()))
    }
}

/// One Sort Key.
struct Key(SortKey);

impl<'de> Deserialize<'de> for Key {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let Spelled {
            attr,
            direction,
            nulls,
        } = Spelled::deserialize(deserializer)?;
        Ok(Self(SortKey {
            attribute: attr,
            direction,
            nulls,
        }))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Spelled {
    #[serde(deserialize_with = "attribute")]
    attr: FieldPath,
    #[serde(default, deserialize_with = "direction")]
    direction: Option<SortDirection>,
    #[serde(default, deserialize_with = "nulls")]
    nulls: Option<NullPlacement>,
}

fn direction<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<SortDirection>, D::Error> {
    match String::deserialize(deserializer)?.as_str() {
        "asc" => Ok(Some(SortDirection::Ascending)),
        "desc" => Ok(Some(SortDirection::Descending)),
        other => Err(de::Error::unknown_variant(other, &["asc", "desc"])),
    }
}

fn nulls<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<NullPlacement>, D::Error> {
    match String::deserialize(deserializer)?.as_str() {
        "first" => Ok(Some(NullPlacement::NullsFirst)),
        "last" => Ok(Some(NullPlacement::NullsLast)),
        other => Err(de::Error::unknown_variant(other, &["first", "last"])),
    }
}

/// One predicate node: a mapping of one key, which names the node's kind,
/// to its body.
struct PredicateNode(Predicate);

impl<'de> Deserialize<'de> for PredicateNode {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(PredicateNodeVisitor)
    }
}

struct PredicateNodeVisitor;

impl<'de> Visitor<'de> for PredicateNodeVisitor {
    type Value = PredicateNode;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a predicate node: a mapping of one key, naming its kind")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut node: A) -> Result<PredicateNode, A::Error> {
        let key: String = node
            .next_key()?
            .ok_or_else(|| de::Error::custom("a predicate node names no kind"))?;
        let kind = PredicateNodeKind::from_key(&key).ok_or_else(|| {
            de::Error::custom(format_args!(
                "`{key}` is no predicate node Parallax reads; it reads {}",
                PredicateNodeKind::keys().collect::<Vec<_>>().join(", ")
            ))
        })?;
        let read = match kind {
            PredicateNodeKind::Constant(constant) => {
                node.next_value::<Object<NoFields>>()?;
                PredicateNode(Predicate::Constant(constant))
            }
            PredicateNodeKind::Compare(operator) => {
                let Object(Compare { path, value }) = node.next_value()?;
                PredicateNode(Predicate::Compare {
                    operator,
                    subject: subject(path),
                    operand: ScalarInput::Literal(value),
                })
            }
            PredicateNodeKind::Between => {
                let Object(Between { path, lower, upper }) = node.next_value()?;
                PredicateNode(Predicate::Between {
                    subject: subject(path),
                    lower: ScalarInput::Literal(lower),
                    upper: ScalarInput::Literal(upper),
                })
            }
            PredicateNodeKind::NullCheck { is_null } => {
                let Object(NullCheck { path }) = node.next_value()?;
                PredicateNode(Predicate::NullCheck {
                    subject: path,
                    is_null,
                })
            }
            PredicateNodeKind::Match(operator) => {
                let Object(Match {
                    path,
                    value,
                    case_insensitive,
                }) = node.next_value()?;
                PredicateNode(Predicate::Match {
                    operator,
                    subject: subject(path),
                    pattern: value,
                    case_insensitive,
                })
            }
            PredicateNodeKind::Membership { negated } => {
                PredicateNode(membership(negated, node.next_value()?))
            }
            PredicateNodeKind::And | PredicateNodeKind::Or => {
                junction(&key, kind, node.next_value()?)?
            }
            PredicateNodeKind::Not | PredicateNodeKind::Group => unary(kind, node.next_value()?),
            PredicateNodeKind::Quantified(quantifier) => {
                quantified(quantifier, node.next_value()?)?
            }
            PredicateNodeKind::Presence { negated } => presence(negated, node.next_value()?),
            PredicateNodeKind::Narrow => {
                let Object(Narrow { path, to, operand }) = node.next_value()?;
                PredicateNode(Predicate::Narrow {
                    path,
                    selection: to.0,
                    operand: Box::new(operand.0),
                })
            }
        };
        match node.next_key::<IgnoredAny>()? {
            Some(_) => Err(de::Error::custom(format_args!(
                "a predicate node has one key, and `{key}` has a sibling"
            ))),
            None => Ok(read),
        }
    }
}

/// `and` or `or`, as `kind` names it, over the body `junction` holds, which
/// joins at least two operands.
fn junction<E: de::Error>(
    key: &str,
    kind: PredicateNodeKind,
    Object(Junction { operands }): Object<Junction>,
) -> Result<PredicateNode, E> {
    if operands.len() < 2 {
        return Err(E::custom(format_args!(
            "`{key}` joins {} operand(s), and a junction joins at least two",
            operands.len()
        )));
    }
    let operands = operands
        .into_iter()
        .map(|PredicateNode(operand)| operand)
        .collect();
    Ok(PredicateNode(if kind == PredicateNodeKind::And {
        Predicate::And(operands)
    } else {
        Predicate::Or(operands)
    }))
}

/// `not` or `group`, as `kind` names it, over the body `unary` holds.
fn unary(
    kind: PredicateNodeKind,
    Object(Unary {
        operand: PredicateNode(operand),
    }): Object<Unary>,
) -> PredicateNode {
    PredicateNode(if kind == PredicateNodeKind::Not {
        Predicate::Not(Box::new(operand))
    } else {
        Predicate::Group(Box::new(operand))
    })
}

/// `exists`, or `notExists` where `negated`, over a path condition.
fn presence(
    negated: bool,
    Object(PathCondition { path, condition }): Object<PathCondition>,
) -> PredicateNode {
    PredicateNode(Predicate::Presence {
        path,
        condition: condition.map(|PredicateNode(condition)| Box::new(condition)),
        negated,
    })
}

/// A membership of the body `membership` holds.
fn membership(negated: bool, Object(Membership { path, values }): Object<Membership>) -> Predicate {
    Predicate::Membership {
        subject: subject(path),
        operands: values.into_iter().map(ScalarInput::Literal).collect(),
        negated,
    }
}

/// A quantifier over a path condition, where `all` always states its condition.
fn quantified<E: de::Error>(
    quantifier: Quantifier,
    Object(PathCondition { path, condition }): Object<PathCondition>,
) -> Result<PredicateNode, E> {
    if quantifier == Quantifier::All && condition.is_none() {
        return Err(E::custom(format_args!(
            "`all` over {path} states no `where`, which it always takes"
        )));
    }
    Ok(PredicateNode(Predicate::Quantified {
        quantifier,
        path,
        condition: condition.map(|PredicateNode(condition)| Box::new(condition)),
    }))
}

/// An object with no fields, which is the body of a constant and of `history`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NoFields {}

/// The body of a comparison: its subject, or none for the scalar element a
/// quantifier binds, and one literal.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Compare {
    #[serde(default, deserialize_with = "optional_path")]
    path: Option<FieldPath>,
    value: Literal,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Between {
    #[serde(default, deserialize_with = "optional_path")]
    path: Option<FieldPath>,
    lower: Literal,
    upper: Literal,
}

/// The body of a null check, which always names a field.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NullCheck {
    #[serde(deserialize_with = "path")]
    path: FieldPath,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Match {
    #[serde(default, deserialize_with = "optional_path")]
    path: Option<FieldPath>,
    value: String,
    #[serde(rename = "caseInsensitive", default, deserialize_with = "present")]
    case_insensitive: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Membership {
    #[serde(default, deserialize_with = "optional_path")]
    path: Option<FieldPath>,
    values: Vec<Literal>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Junction {
    operands: Vec<PredicateNode>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Unary {
    operand: PredicateNode,
}

/// The body of a quantifier or a presence test: the path it reaches, and
/// the predicate the scope it binds reads, where it states one.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PathCondition {
    #[serde(deserialize_with = "path")]
    path: FieldPath,
    #[serde(rename = "where", default, deserialize_with = "present")]
    condition: Option<PredicateNode>,
}

/// An optional clause a document states, which it omits rather than
/// spelling as null.
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

/// The body of a `narrow` node: the Subtype Selection, the predicate read
/// over the narrowed position, and the related entity it narrows, where it
/// names one in place of the position the enclosing scope is at.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Narrow {
    #[serde(default, deserialize_with = "optional_path")]
    path: Option<FieldPath>,
    to: Selection,
    operand: PredicateNode,
}

/// An operation's subject: the field its path names, or the bound scalar
/// element where it names none.
fn subject(path: Option<FieldPath>) -> FieldPath {
    path.unwrap_or_else(FieldPath::element)
}

/// The queried Entity as a document spells it, bare or canonical.
fn target<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    let text = String::deserialize(deserializer)?;
    if is_entity_name(&text) {
        Ok(text)
    } else {
        Err(de::Error::custom(format_args!(
            "`{text}` is no entity name"
        )))
    }
}

/// A cap on the roots a query returns: a positive integral number, however
/// it is written, as `1`, `1.0` and `1e0` all are.
fn limit<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<u64>, D::Error> {
    match Literal::deserialize(deserializer)?.count() {
        Some(limit) if limit > 0 => Ok(Some(limit)),
        _ => Err(de::Error::custom(format_args!(
            "a `limit` caps the roots at a positive integral count, at most {}",
            u64::MAX
        ))),
    }
}

/// A segment's relationship: an Entity, bare or canonical, and one field.
fn relationship<'de, D: Deserializer<'de>>(deserializer: D) -> Result<FieldPath, D::Error> {
    let text = String::deserialize(deserializer)?;
    FieldPath::parse_attribute(&text)
        .ok_or_else(|| de::Error::custom(format_args!("`{text}` is no relationship reference")))
}

/// A Sort Key's attribute: an Entity, bare or canonical, and one field.
fn attribute<'de, D: Deserializer<'de>>(deserializer: D) -> Result<FieldPath, D::Error> {
    let text = String::deserialize(deserializer)?;
    FieldPath::parse_attribute(&text)
        .ok_or_else(|| de::Error::custom(format_args!("`{text}` is no attribute reference")))
}

fn optional_path<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<FieldPath>, D::Error> {
    path(deserializer).map(Some)
}

/// A path as a document spells it, Entity-qualified or relative.
fn path<'de, D: Deserializer<'de>>(deserializer: D) -> Result<FieldPath, D::Error> {
    let text = String::deserialize(deserializer)?;
    FieldPath::parse(&text)
        .ok_or_else(|| de::Error::custom(format_args!("`{text}` is no predicate path")))
}
