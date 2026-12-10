//! The query document reader: a canonical Object Query, as a serving request
//! or a compatibility case carries it, read into a [`WireQuery`].
//!
//! A document that is no well-formed Object Query fails as the
//! deserializer's own error. Everything the model decides, its entity, paths
//! and literals, is resolved when the query is read.

use std::fmt;
use std::marker::PhantomData;

use parallax_core::{
    Literal, NodeKind, NullPlacement, ObjectQuery, Operand, Path, Predicate, SortDirection,
    SortKey, is_entity_spelling,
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
            order_by,
            limit,
        }) = Object::deserialize(deserializer)?;
        Ok(Self::of(
            target,
            ObjectQuery {
                predicate: predicate.0,
                order_by: order_by.into_iter().flat_map(|Keys(keys)| keys).collect(),
                limit,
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
    #[serde(rename = "orderBy", default)]
    order_by: Option<Keys>,
    #[serde(default, deserialize_with = "limit")]
    limit: Option<u64>,
}

/// An `orderBy` clause: Sort Keys, of which it holds at least one.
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
            direction: match direction {
                Direction::Asc => SortDirection::Ascending,
                Direction::Desc => SortDirection::Descending,
            },
            nulls: match nulls {
                Nulls::First => NullPlacement::NullsFirst,
                Nulls::Last => NullPlacement::NullsLast,
            },
        }))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Spelled {
    #[serde(deserialize_with = "attribute")]
    attr: Path,
    #[serde(default)]
    direction: Direction,
    #[serde(default)]
    nulls: Nulls,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "lowercase")]
enum Direction {
    #[default]
    Asc,
    Desc,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "lowercase")]
enum Nulls {
    First,
    #[default]
    Last,
}

/// One predicate node: a mapping of one key, which names the node's kind,
/// to its body.
struct Node(Predicate);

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
        let predicate = match kind {
            NodeKind::Constant(constant) => {
                node.next_value::<Object<Empty>>()?;
                Predicate::Constant(constant)
            }
            NodeKind::Compare(operator) => {
                let Object(Comparison { path, value }) = node.next_value()?;
                Predicate::Compare {
                    operator,
                    subject: subject(path),
                    operand: Operand::Serialized(value),
                }
            }
            NodeKind::Between => {
                let Object(Range { path, lower, upper }) = node.next_value()?;
                Predicate::Between {
                    subject: subject(path),
                    lower: Operand::Serialized(lower),
                    upper: Operand::Serialized(upper),
                }
            }
            NodeKind::NullCheck { is_null } => {
                let Object(NullCheck { path }) = node.next_value()?;
                Predicate::NullCheck {
                    subject: path,
                    is_null,
                }
            }
            NodeKind::Match(operator) => {
                let Object(Match {
                    path,
                    value,
                    case_insensitive,
                }) = node.next_value()?;
                Predicate::Match {
                    operator,
                    subject: subject(path),
                    pattern: value,
                    case_insensitive,
                }
            }
            NodeKind::Membership { negated } => {
                let Object(Membership { path, values }) = node.next_value()?;
                if values.is_empty() {
                    return Err(de::Error::custom(format_args!(
                        "`{key}` compares {} with no values",
                        subject(path)
                    )));
                }
                Predicate::Membership {
                    subject: subject(path),
                    operands: values.into_iter().map(Operand::Serialized).collect(),
                    negated,
                }
            }
            NodeKind::And | NodeKind::Or => {
                let Object(Junction { operands }) = node.next_value()?;
                if operands.len() < 2 {
                    return Err(de::Error::custom(format_args!(
                        "`{key}` joins {} operand(s), and a junction joins at least two",
                        operands.len()
                    )));
                }
                let operands = operands.into_iter().map(|Node(operand)| operand).collect();
                if kind == NodeKind::And {
                    Predicate::And(operands)
                } else {
                    Predicate::Or(operands)
                }
            }
            NodeKind::Not | NodeKind::Group => {
                let Object(Unary {
                    operand: Node(operand),
                }) = node.next_value()?;
                if kind == NodeKind::Not {
                    Predicate::Not(Box::new(operand))
                } else {
                    Predicate::Group(Box::new(operand))
                }
            }
        };
        match node.next_key::<IgnoredAny>()? {
            Some(_) => Err(de::Error::custom(format_args!(
                "a predicate node has one key, and `{key}` has a sibling"
            ))),
            None => Ok(Node(predicate)),
        }
    }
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

/// A cap on the roots a query returns, which is positive.
fn limit<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<u64>, D::Error> {
    match u64::deserialize(deserializer)? {
        0 => Err(de::Error::custom(
            "a `limit` caps the roots at a positive count",
        )),
        limit => Ok(Some(limit)),
    }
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
