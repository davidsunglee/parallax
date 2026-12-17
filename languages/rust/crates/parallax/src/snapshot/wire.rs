//! The Wire projection: a node's canonical Wire value, its object's
//! attributes and each relationship loaded at its entry nested under the
//! relationship's name.

use std::fmt;
use std::sync::Arc;

use parallax_core::{
    DomainModel, EntityId, EntityMetadata, EntityRow, FieldPosition, RowValue, TemporalBound,
    Value, WIRE_TYPE_KEY,
};

use super::SnapshotGraph;

impl SnapshotGraph {
    /// The Wire value of the tree position's entry at `entry`: its
    /// object's attributes, then each relationship the position includes
    /// that is loaded at the entry.
    pub(super) fn wire(&self, tree_position: u32, entry: u32) -> WireObject {
        let location = self.location(tree_position, entry);
        let arena = self.arena(location);
        let entity = self.model.entity_by_id(arena.entity);
        let row = arena.objects.wire(location.object, entity);
        let entries = &self.position_entries[tree_position as usize];
        let related = self
            .includes
            .included(tree_position)
            .enumerate()
            .filter(|(index, _)| entries.related_entries(*index).loaded(entry))
            .map(|(index, included)| {
                let targets = entries.related_entries(index);
                let related = if included.to_many {
                    Related::Many(
                        targets
                            .many(entry)
                            .iter()
                            .map(|&target| self.wire(included.tree_position, target))
                            .collect(),
                    )
                } else {
                    Related::One(
                        targets
                            .one(entry)
                            .map(|target| Box::new(self.wire(included.tree_position, target))),
                    )
                };
                (Arc::clone(&included.name), related)
            })
            .collect();
        WireObject {
            model: self.model.clone(),
            entity: entity.id(),
            row,
            related,
        }
    }
}

/// An entity's canonical Wire value: each attribute's name and value, in
/// field order, then each relationship its read included at the node's
/// path, under the relationship's name.
#[derive(Clone)]
pub struct WireObject {
    model: DomainModel,
    entity: EntityId,
    /// Each attribute's value, and the milestone's intervals.
    row: EntityRow,
    related: Box<[(Arc<str>, Related)]>,
}

#[derive(Clone)]
enum Related {
    One(Option<Box<WireObject>>),
    Many(Vec<WireObject>),
}

/// One field of a [`WireObject`]: an attribute's value, an endpoint of a
/// milestone's interval, or what an included relationship reaches.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WireField<'w> {
    Value(&'w Value),
    /// An As-Of Axis's endpoint: a start as an instant, an end as an
    /// instant or the open end.
    TemporalBound(TemporalBound),
    /// A to-one relationship's target, or `None` where it has none.
    ToOne(Option<&'w WireObject>),
    /// A to-many relationship's targets, in its declared order.
    ToMany(&'w [WireObject]),
}

/// Each attribute of `entity` with what `row` holds for it, in field
/// order: an absent field's value as null.
pub(super) fn fields<'r>(
    entity: EntityMetadata<'r>,
    row: &'r EntityRow,
) -> impl Iterator<Item = (&'r str, WireField<'r>)> {
    entity
        .attributes()
        .enumerate()
        .map(move |(position, attribute)| {
            let field = row
                .row_value(entity, FieldPosition::new(position))
                .map_or(WireField::Value(&Value::Null), wire_field);
            (attribute.name(), field)
        })
}

/// The Wire field of what a row holds for one field.
fn wire_field(held: RowValue<'_>) -> WireField<'_> {
    match held {
        RowValue::Value(value) => WireField::Value(value),
        RowValue::TemporalBound(bound) => WireField::TemporalBound(bound),
    }
}

impl WireObject {
    /// The value of the attribute named `attribute`; none for an endpoint of
    /// a milestone's interval, which [`temporal_bound`](Self::temporal_bound)
    /// reads.
    #[must_use]
    pub fn get(&self, attribute: &str) -> Option<&Value> {
        match self.field(attribute)? {
            WireField::Value(value) => Some(value),
            _ => None,
        }
    }

    /// The endpoint the attribute named `attribute` holds, an As-Of Axis's
    /// start or end; none for another attribute.
    #[must_use]
    pub fn temporal_bound(&self, attribute: &str) -> Option<TemporalBound> {
        match self.field(attribute)? {
            WireField::TemporalBound(bound) => Some(bound),
            _ => None,
        }
    }

    /// The field named `name`: an attribute, or a relationship the read
    /// included.
    #[must_use]
    pub fn field(&self, name: &str) -> Option<WireField<'_>> {
        self.iter()
            .find_map(|(field, value)| (field == name).then_some(value))
    }

    /// Each field's name and value: the attributes in field order, then
    /// the concrete entity's canonical name under `_type` on a node of an
    /// inheritance family, then the included relationships.
    pub fn iter(&self) -> impl Iterator<Item = (&str, WireField<'_>)> {
        let entity = self.model.entity_by_id(self.entity);
        let wire_type = entity
            .wire_type()
            .map(|wire_type| (WIRE_TYPE_KEY, WireField::Value(wire_type)));
        let related = self.related.iter().map(|(name, related)| {
            let field = match related {
                Related::One(target) => WireField::ToOne(target.as_deref()),
                Related::Many(targets) => WireField::ToMany(targets),
            };
            (&**name, field)
        });
        fields(entity, &self.row).chain(wire_type).chain(related)
    }
}

impl PartialEq for WireObject {
    fn eq(&self, other: &Self) -> bool {
        self.iter().eq(other.iter())
    }
}

impl fmt::Debug for WireObject {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_map().entries(self.iter()).finish()
    }
}

#[cfg(feature = "serde")]
impl serde::Serialize for WireObject {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_map(self.iter())
    }
}

#[cfg(feature = "serde")]
impl serde::Serialize for WireField<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Value(value) => value.serialize(serializer),
            Self::TemporalBound(bound) => bound.serialize(serializer),
            Self::ToOne(target) => target.serialize(serializer),
            Self::ToMany(targets) => serializer.collect_seq(targets.iter()),
        }
    }
}
