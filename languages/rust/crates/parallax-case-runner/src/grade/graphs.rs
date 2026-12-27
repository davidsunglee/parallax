//! How the graphs of a read or a scenario's step compare.

use std::cmp::Ordering;

use parallax::{
    EntityMetadata, NeutralType, NullPlacement, Numeric, RelationshipMetadata, SortDirection,
    TemporalDimension,
};
use parallax_yaml_json::{JsonValue, Mapping};

use super::values::canonical;
use crate::json::{member, object, record, sequence};
use crate::perform::concrete_of;

/// Whether the roots a read or step whose fields are `read` delivers compare
/// in order: a page's and a stream's do.
pub(super) fn ordered_roots(read: &Mapping) -> bool {
    read.get("stream").is_some() || read.get("page").is_some()
}

/// Relationship lists compare as multisets. Independently, the published
/// children must follow the declared keys, with residual ties free.
fn child_order(
    relationship: RelationshipMetadata<'_>,
    left: &JsonValue,
    right: &JsonValue,
) -> Option<Ordering> {
    for term in relationship.order_by() {
        let key = term.attribute().name();
        let (a, b) = (member(left, key)?, member(right, key)?);
        let order = match (a, b) {
            _ if a == b => continue,
            (JsonValue::Null, _) | (_, JsonValue::Null) => {
                let first = term.nulls() == NullPlacement::NullsFirst;
                return Some(if matches!(a, JsonValue::Null) == first {
                    Ordering::Less
                } else {
                    Ordering::Greater
                });
            }
            (JsonValue::String(a), JsonValue::String(b))
                if matches!(term.attribute().neutral_type(), NeutralType::Numeric(_)) =>
            {
                a.parse::<Numeric>().ok()?.cmp(&b.parse().ok()?)
            }
            (JsonValue::String(a), JsonValue::String(b)) => a.cmp(b),
            (JsonValue::Bool(a), JsonValue::Bool(b)) => a.cmp(b),
            _ => a.numeric_cmp(b)?,
        };
        if order != Ordering::Equal {
            return Some(if term.direction() == SortDirection::Descending {
                order.reverse()
            } else {
                order
            });
        }
    }
    Some(Ordering::Equal)
}

#[derive(Clone, Copy)]
enum Graph {
    Stated,
    Published,
}

impl Graph {
    fn nodes(
        self,
        entity: EntityMetadata<'_>,
        nodes: &[JsonValue],
        ordered: bool,
    ) -> Option<Vec<JsonValue>> {
        let mut nodes: Vec<_> = nodes
            .iter()
            .map(|value| self.node(entity, value))
            .collect::<Option<_>>()?;
        if !ordered {
            nodes.sort_by_cached_key(|node| format!("{node:?}"));
        }
        Some(nodes)
    }

    fn node(self, entity: EntityMetadata<'_>, value: &JsonValue) -> Option<JsonValue> {
        let JsonValue::Mapping(fields) = value else {
            return Some(canonical(value));
        };
        let entity = concrete_of(entity, fields).ok()?;
        let entries = fields
            .iter()
            .map(|(name, value)| {
                let key = name.split_once('[').map_or(name, |(base, _)| base);
                let value = match entity.relationship(key) {
                    Some(relationship) => self.related(relationship, value)?,
                    None => canonical(value),
                };
                Some((name.to_owned(), value))
            })
            .collect::<Option<Vec<_>>>()?;
        Some(canonical(&object(entries)))
    }

    fn related(
        self,
        relationship: RelationshipMetadata<'_>,
        value: &JsonValue,
    ) -> Option<JsonValue> {
        let JsonValue::Sequence(children) = value else {
            return self.node(relationship.target(), value);
        };
        if matches!(self, Self::Published)
            && !children
                .is_sorted_by(|a, b| child_order(relationship, a, b).is_some_and(Ordering::is_le))
        {
            return None;
        }
        self.nodes(relationship.target(), children, false)
            .map(JsonValue::Sequence)
    }
}

/// Whether a read of `target` observed the graph `stated`, its roots in the
/// order delivered where `ordered`.
pub(super) fn same_graph(
    target: EntityMetadata<'_>,
    ordered: bool,
    observed: Option<&JsonValue>,
    stated: &JsonValue,
) -> bool {
    let roots = |side: Graph, value: &JsonValue| {
        let JsonValue::Mapping(graph) = value else {
            return None;
        };
        let JsonValue::Sequence(nodes) = graph.get(target.identity().name())? else {
            return None;
        };
        if graph.iter().len() != 1 {
            return None;
        }
        side.nodes(target, nodes, ordered)
    };
    let expected = roots(Graph::Stated, stated);
    expected.is_some() && observed.and_then(|graph| roots(Graph::Published, graph)) == expected
}

/// Whether a read case's read observed the graph `stated`, as [`same_graph`]
/// compares it, each classified root's null in its own place.
pub(super) fn same_result_graph(
    target: EntityMetadata<'_>,
    ordered: bool,
    observed: Option<&JsonValue>,
    stated: &JsonValue,
) -> bool {
    let nulls = |graph| {
        let roots = sequence(member(graph, target.identity().name())).iter();
        let nulls = roots
            .enumerate()
            .filter(|(_, root)| **root == JsonValue::Null);
        nulls.map(|(at, _)| at).collect::<Vec<_>>()
    };
    same_graph(target, ordered, observed, stated) && observed.map(nulls) == Some(nulls(stated))
}

/// Whether a read of a target, whose roots compare in order or not, observed
/// the graph or graphs a case states.
pub(super) type Agrees = fn(EntityMetadata<'_>, bool, Option<&JsonValue>, &JsonValue) -> bool;

/// Whether a milestone-set read observed each `{pin, graph}` entry `stated`
/// states, in its order and holding nothing else: the same pin, the same graph
/// as a whole read or a window compares one, and every observed root of the
/// entry standing at its pin, its start on each declared dimension the pin's
/// instant there.
pub(super) fn same_graphs(
    target: EntityMetadata<'_>,
    ordered: bool,
    observed: Option<&JsonValue>,
    stated: &JsonValue,
) -> bool {
    let (JsonValue::Sequence(stated), Some(JsonValue::Sequence(observed))) = (stated, observed)
    else {
        return false;
    };
    stated.len() == observed.len()
        && stated.iter().zip(observed).all(|(stated, observed)| {
            let (Some([pin, graph]), Some([stated_pin, stated_graph])) = (
                record(observed, ["pin", "graph"]),
                record(stated, ["pin", "graph"]),
            ) else {
                return false;
            };
            canonical(pin) == canonical(stated_pin)
                && same_result_graph(target, ordered, Some(graph), stated_graph)
                && stands_at(target, pin, graph)
        })
}

/// Whether every valid root of `graph` holds the instant `pin` states for
/// each dimension `target` declares in that dimension's start, and `pin`
/// states no other dimension. A classified root's null states no start.
fn stands_at(target: EntityMetadata<'_>, pin: &JsonValue, graph: &JsonValue) -> bool {
    let JsonValue::Mapping(pin) = pin else {
        return false;
    };
    let Some(JsonValue::Sequence(roots)) = member(graph, target.identity().name()) else {
        return false;
    };
    let starts: Vec<_> = target
        .as_of_axes()
        .map(|axis| {
            let spelling = match axis.dimension() {
                TemporalDimension::ValidTime => "valid-time",
                TemporalDimension::TransactionTime => "transaction-time",
            };
            (pin.get(spelling), axis.start().name())
        })
        .collect();
    pin.iter().len() == starts.len()
        && roots.iter().all(|root| {
            matches!(root, JsonValue::Null)
                || starts
                    .iter()
                    .all(|(instant, start)| instant.is_some() && member(root, start) == *instant)
        })
}
