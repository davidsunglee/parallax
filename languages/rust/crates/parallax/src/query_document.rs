//! The query document reader: a canonical Object Query, as a serving request
//! or a compatibility case carries it, read into a [`WireQuery`].
//!
//! A document that is no well-formed Object Query fails as the
//! deserializer's own error. Everything the model decides, its entity, paths
//! and literals, is resolved when the query is read. A clause the document
//! grammar admits and Parallax does not execute yet is read, and the read
//! refuses it.

use std::fmt;
use std::marker::PhantomData;

use parallax_core::{
    IncludePath, Literal, NeutralType, NodeKind, NullPlacement, ObjectQuery, Operand, Path,
    Predicate, Quantifier, SortDirection, SortKey, UnbuiltClause, Value, is_entity_spelling,
};
use serde::de::value::MapAccessDeserializer;
use serde::de::{self, IgnoredAny, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};

use crate::read::WireQuery;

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
        let unbuilt = [
            narrow_to.map(|_| UnbuiltClause::ResultNarrowing),
            temporal.map(|_| UnbuiltClause::TemporalSelection),
            predicate
                .narrows
                .then_some(UnbuiltClause::PredicateNarrowing),
        ]
        .into_iter()
        .chain(includes.iter().map(|Object(path)| path.unbuilt))
        .flatten()
        .next();
        Ok(Self::of(
            target,
            ObjectQuery {
                predicate: predicate.predicate,
                order_by: order_by.0,
                limit,
                includes: includes.into_iter().map(|Object(path)| path.path).collect(),
                unbuilt,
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
    predicate: Node,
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

/// One Include Path: the relationships it follows, of which it names at
/// least one, and the first narrowing it states, which Parallax does not
/// execute yet.
struct Included {
    path: IncludePath,
    unbuilt: Option<UnbuiltClause>,
}

impl<'de> Deserialize<'de> for Included {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let Segments {
            applies_to,
            segments,
        } = Segments::deserialize(deserializer)?;
        if segments.is_empty() {
            return Err(de::Error::custom("an Include Path names no segment"));
        }
        let narrowed = segments
            .iter()
            .any(|Object(segment)| segment.narrow_to.is_some());
        Ok(Self {
            unbuilt: applies_to
                .map(|_| UnbuiltClause::SourceGuard)
                .or(narrowed.then_some(UnbuiltClause::SegmentNarrowing)),
            path: IncludePath {
                segments: segments
                    .into_iter()
                    .map(|Object(segment)| segment.rel)
                    .collect(),
            },
        })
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
/// Entity, bare or canonical, and one of its members, and the Subtype
/// Selection it narrows the relationship's target to.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Segment {
    #[serde(deserialize_with = "relationship")]
    rel: Path,
    #[serde(rename = "narrowTo", default, deserialize_with = "present")]
    narrow_to: Option<Selection>,
}

/// A Subtype Selection: Entities, bare or canonical, of which it names at
/// least one and none twice.
struct Selection;

impl<'de> Deserialize<'de> for Selection {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let entities = Vec::<String>::deserialize(deserializer)?;
        if entities.is_empty() {
            return Err(de::Error::custom("a Subtype Selection names no entity"));
        }
        if let Some(entity) = entities.iter().find(|entity| !is_entity_spelling(entity)) {
            return Err(de::Error::custom(format_args!(
                "`{entity}` is no entity name"
            )));
        }
        if let Some((index, entity)) = entities
            .iter()
            .enumerate()
            .find(|(index, entity)| entities[..*index].contains(entity))
        {
            return Err(de::Error::custom(format_args!(
                "a Subtype Selection names `{entity}` twice, again at {index}"
            )));
        }
        Ok(Self)
    }
}

/// A `temporal` clause: one Temporal Selection for each dimension it names,
/// of which it names at least one.
struct Temporal;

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
        Ok(Self)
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
/// `asOfRange` or `history`, to its body.
struct TemporalSelection;

impl<'de> Deserialize<'de> for TemporalSelection {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(TemporalSelectionVisitor)
    }
}

struct TemporalSelectionVisitor;

impl<'de> Visitor<'de> for TemporalSelectionVisitor {
    type Value = TemporalSelection;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a Temporal Selection: a mapping of one key, naming its kind")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut selection: A) -> Result<TemporalSelection, A::Error> {
        let key: String = selection
            .next_key()?
            .ok_or_else(|| de::Error::custom("a Temporal Selection names no kind"))?;
        match key.as_str() {
            "asOf" => {
                let coordinate: String = selection.next_value()?;
                if coordinate.is_empty() || coordinate == "now" {
                    return Err(de::Error::custom(format_args!(
                        "`{coordinate}` is no temporal coordinate: `latest` or an instant"
                    )));
                }
            }
            "asOfRange" => {
                let Object(Window { start, end }) = selection.next_value()?;
                if let Some(bound) = [start, end]
                    .into_iter()
                    .find(|bound| bound.is_empty() || bound == "latest" || bound == "now")
                {
                    return Err(de::Error::custom(format_args!(
                        "`{bound}` is no finite instant, which a range's bounds are"
                    )));
                }
            }
            "history" => {
                selection.next_value::<Object<Empty>>()?;
            }
            other => {
                return Err(de::Error::unknown_variant(
                    other,
                    &["asOf", "asOfRange", "history"],
                ));
            }
        }
        match selection.next_key::<IgnoredAny>()? {
            Some(_) => Err(de::Error::custom(format_args!(
                "a Temporal Selection has one key, and `{key}` has a sibling"
            ))),
            None => Ok(TemporalSelection),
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
            direction: direction.unwrap_or(SortDirection::Ascending),
            nulls: nulls.unwrap_or(NullPlacement::NullsLast),
        }))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Spelled {
    #[serde(deserialize_with = "attribute")]
    attr: Path,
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
/// to its body. A `narrow` node, which Parallax does not execute yet, reads
/// as `true` and marks the tree it is part of.
struct Node {
    predicate: Predicate,
    narrows: bool,
}

impl Node {
    fn of(predicate: Predicate) -> Self {
        Self {
            predicate,
            narrows: false,
        }
    }
}

impl<'de> Deserialize<'de> for Node {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(NodeVisitor)
    }
}

struct NodeVisitor;

impl<'de> Visitor<'de> for NodeVisitor {
    type Value = Node;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a predicate node: a mapping of one key, naming its kind")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut node: A) -> Result<Node, A::Error> {
        let key: String = node
            .next_key()?
            .ok_or_else(|| de::Error::custom("a predicate node names no kind"))?;
        let kind = NodeKind::from_key(&key).ok_or_else(|| {
            de::Error::custom(format_args!(
                "`{key}` is no predicate node Parallax reads; it reads {}",
                NodeKind::keys().collect::<Vec<_>>().join(", ")
            ))
        })?;
        let read = match kind {
            NodeKind::Constant(constant) => {
                node.next_value::<Object<Empty>>()?;
                Node::of(Predicate::Constant(constant))
            }
            NodeKind::Compare(operator) => {
                let Object(Comparison { path, value }) = node.next_value()?;
                Node::of(Predicate::Compare {
                    operator,
                    subject: subject(path),
                    operand: Operand::Serialized(value),
                })
            }
            NodeKind::Between => {
                let Object(Range { path, lower, upper }) = node.next_value()?;
                Node::of(Predicate::Between {
                    subject: subject(path),
                    lower: Operand::Serialized(lower),
                    upper: Operand::Serialized(upper),
                })
            }
            NodeKind::NullCheck { is_null } => {
                let Object(NullCheck { path }) = node.next_value()?;
                Node::of(Predicate::NullCheck {
                    subject: path,
                    is_null,
                })
            }
            NodeKind::Match(operator) => {
                let Object(Match {
                    path,
                    value,
                    case_insensitive,
                }) = node.next_value()?;
                Node::of(Predicate::Match {
                    operator,
                    subject: subject(path),
                    pattern: value,
                    case_insensitive,
                })
            }
            NodeKind::Membership { negated } => {
                Node::of(membership(&key, negated, node.next_value()?)?)
            }
            NodeKind::And | NodeKind::Or => junction(&key, kind, node.next_value()?)?,
            NodeKind::Not | NodeKind::Group => unary(kind, node.next_value()?),
            NodeKind::Quantified(quantifier) => quantified(quantifier, node.next_value()?)?,
            NodeKind::Presence { negated } => presence(negated, node.next_value()?),
            NodeKind::Narrow => {
                let Object(Narrowing { .. }) = node.next_value()?;
                Node {
                    predicate: Predicate::Constant(true),
                    narrows: true,
                }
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
    kind: NodeKind,
    Object(Junction { operands }): Object<Junction>,
) -> Result<Node, E> {
    if operands.len() < 2 {
        return Err(E::custom(format_args!(
            "`{key}` joins {} operand(s), and a junction joins at least two",
            operands.len()
        )));
    }
    let narrows = operands.iter().any(|operand| operand.narrows);
    let operands = operands
        .into_iter()
        .map(|operand| operand.predicate)
        .collect();
    Ok(Node {
        predicate: if kind == NodeKind::And {
            Predicate::And(operands)
        } else {
            Predicate::Or(operands)
        },
        narrows,
    })
}

/// `not` or `group`, as `kind` names it, over the body `unary` holds.
fn unary(
    kind: NodeKind,
    Object(Unary {
        operand: Node { predicate, narrows },
    }): Object<Unary>,
) -> Node {
    Node {
        predicate: if kind == NodeKind::Not {
            Predicate::Not(Box::new(predicate))
        } else {
            Predicate::Group(Box::new(predicate))
        },
        narrows,
    }
}

/// `exists`, or `notExists` where `negated`, over the body `related` holds.
fn presence(negated: bool, Object(Related { path, condition }): Object<Related>) -> Node {
    Node {
        narrows: condition
            .as_ref()
            .is_some_and(|condition| condition.narrows),
        predicate: Predicate::Presence {
            relationship: path,
            condition: condition.map(|condition| Box::new(condition.predicate)),
            negated,
        },
    }
}

/// A membership of the body `membership` holds, which lists a value.
fn membership<E: de::Error>(
    key: &str,
    negated: bool,
    Object(Membership { path, values }): Object<Membership>,
) -> Result<Predicate, E> {
    if values.is_empty() {
        return Err(E::custom(format_args!(
            "`{key}` compares {} with no values",
            subject(path)
        )));
    }
    Ok(Predicate::Membership {
        subject: subject(path),
        operands: values.into_iter().map(Operand::Serialized).collect(),
        negated,
    })
}

/// A quantifier over the body `related`, where `all` always states its
/// condition.
fn quantified<E: de::Error>(
    quantifier: Quantifier,
    Object(Related { path, condition }): Object<Related>,
) -> Result<Node, E> {
    if quantifier == Quantifier::All && condition.is_none() {
        return Err(E::custom(format_args!(
            "`all` over {path} states no `where`, which it always takes"
        )));
    }
    Ok(Node {
        narrows: condition
            .as_ref()
            .is_some_and(|condition| condition.narrows),
        predicate: Predicate::Quantified {
            quantifier,
            relationship: path,
            condition: condition.map(|condition| Box::new(condition.predicate)),
        },
    })
}

/// A constant's body, which holds nothing.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}

/// The body of a comparison: its subject, or none for the scalar element a
/// quantifier binds, and one literal.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Comparison {
    #[serde(default, deserialize_with = "optional_path")]
    path: Option<Path>,
    value: Literal,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Range {
    #[serde(default, deserialize_with = "optional_path")]
    path: Option<Path>,
    lower: Literal,
    upper: Literal,
}

/// The body of a null check, which always names a field.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NullCheck {
    #[serde(deserialize_with = "path")]
    path: Path,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Match {
    #[serde(default, deserialize_with = "optional_path")]
    path: Option<Path>,
    value: String,
    #[serde(rename = "caseInsensitive", default)]
    case_insensitive: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Membership {
    #[serde(default, deserialize_with = "optional_path")]
    path: Option<Path>,
    values: Vec<Literal>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Junction {
    operands: Vec<Node>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Unary {
    operand: Node,
}

/// The body of a quantifier or a presence test: the path it reaches, and
/// the predicate the scope it binds reads, where it states one.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Related {
    #[serde(deserialize_with = "path")]
    path: Path,
    #[serde(rename = "where", default, deserialize_with = "present")]
    condition: Option<Node>,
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
struct Narrowing {
    #[serde(default, deserialize_with = "optional_path")]
    #[expect(
        dead_code,
        reason = "read for its validity alone until narrowing is built"
    )]
    path: Option<Path>,
    #[expect(
        dead_code,
        reason = "read for its validity alone until narrowing is built"
    )]
    to: Selection,
    #[expect(
        dead_code,
        reason = "read for its validity alone until narrowing is built"
    )]
    operand: Node,
}

/// An operation's subject: the field its path names, or the bound scalar
/// element where it names none.
fn subject(path: Option<Path>) -> Path {
    path.unwrap_or_else(Path::element)
}

/// The queried Entity as a document spells it, bare or canonical.
fn target<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    let text = String::deserialize(deserializer)?;
    if is_entity_spelling(&text) {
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
    match Literal::deserialize(deserializer)?.decode(NeutralType::Int64) {
        Ok(Value::Int64(limit)) if limit > 0 => Ok(Some(limit.cast_unsigned())),
        _ => Err(de::Error::custom(format_args!(
            "a `limit` caps the roots at a positive integral count, at most {}",
            i64::MAX
        ))),
    }
}

/// A segment's relationship: an Entity, bare or canonical, and one member.
fn relationship<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Path, D::Error> {
    let text = String::deserialize(deserializer)?;
    Path::parse_attribute(&text)
        .ok_or_else(|| de::Error::custom(format_args!("`{text}` is no relationship reference")))
}

/// A Sort Key's attribute: an Entity, bare or canonical, and one member.
fn attribute<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Path, D::Error> {
    let text = String::deserialize(deserializer)?;
    Path::parse_attribute(&text)
        .ok_or_else(|| de::Error::custom(format_args!("`{text}` is no attribute reference")))
}

fn optional_path<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Path>, D::Error> {
    path(deserializer).map(Some)
}

/// A path as a document spells it, Entity-qualified or relative.
fn path<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Path, D::Error> {
    let text = String::deserialize(deserializer)?;
    Path::parse(&text)
        .ok_or_else(|| de::Error::custom(format_args!("`{text}` is no predicate path")))
}
