//! The query document reader: a canonical Object Query, as a serving request
//! or a compatibility case carries it, read into a [`WireQuery`].
//!
//! A document that is no well-formed Object Query fails as the
//! deserializer's own error. Everything the model decides, its entity, paths
//! and literals, is resolved when the query is read.

use std::fmt;
use std::marker::PhantomData;

use parallax_core::{Literal, NodeKind, ObjectQuery, Operand, Path, Predicate, is_entity_spelling};
use serde::de::value::MapAccessDeserializer;
use serde::de::{self, IgnoredAny, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};

use crate::read::WireQuery;

impl<'de> Deserialize<'de> for WireQuery {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let Object(Document { target, predicate }) = Object::deserialize(deserializer)?;
        Ok(Self::of(
            target,
            ObjectQuery {
                predicate: predicate.0,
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
                    subject: path,
                    operand: Operand::Serialized(value),
                }
            }
            NodeKind::Membership => {
                let Object(Membership { path, values }) = node.next_value()?;
                if values.is_empty() {
                    return Err(de::Error::custom(format_args!(
                        "`{key}` compares {path} with no values"
                    )));
                }
                Predicate::Membership {
                    subject: path,
                    operands: values.into_iter().map(Operand::Serialized).collect(),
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Comparison {
    #[serde(deserialize_with = "path")]
    path: Path,
    value: Literal,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Membership {
    #[serde(deserialize_with = "path")]
    path: Path,
    values: Vec<Literal>,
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

/// A path as a document spells it, Entity-qualified or relative.
fn path<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Path, D::Error> {
    let text = String::deserialize(deserializer)?;
    Path::parse(&text)
        .ok_or_else(|| de::Error::custom(format_args!("`{text}` is no predicate path")))
}
