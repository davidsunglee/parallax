//! The Wire projection: a node's canonical Wire value, its object's
//! attributes and each relationship loaded at its entry nested under the
//! relationship's name.

use std::fmt;
use std::sync::Arc;

use parallax_core::{
    Document, DocumentShape, DomainModel, EntityId, EntityMetadata, EntityRow, FieldForm,
    FieldPosition, FieldShape, FieldValue, RowValue, TemporalBound, Value, WIRE_TYPE_KEY,
};

use super::SnapshotGraph;

impl SnapshotGraph {
    /// The Wire value of the tree position's entry at `entry`: its
    /// object's attributes, then each relationship the position includes
    /// that is loaded at the entry.
    pub(super) fn wire(&self, tree_position: u32, entry: u32) -> WireObject {
        let location = self.location(tree_position, entry);
        let arena = self.arena(location);
        let entity = self.model().entity_by_id(arena.entity);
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
            model: self.model().clone(),
            entity: entity.id(),
            row,
            related,
        }
    }
}

/// An entity's canonical Wire value: each field's name and value, in field
/// order, then each relationship its read included at the node's path,
/// under the relationship's name.
#[derive(Clone)]
pub struct WireObject {
    model: DomainModel,
    entity: EntityId,
    /// Each field's value, and the milestone's intervals.
    row: EntityRow,
    related: Box<[(Arc<str>, Related)]>,
}

#[derive(Clone)]
enum Related {
    One(Option<Box<WireObject>>),
    Many(Vec<WireObject>),
}

/// One field of a [`WireObject`] or a [`WireValueObject`]: a scalar's
/// value, a scalar collection's, a value object's or a collection of them,
/// an endpoint of a milestone's interval, or what an included relationship
/// reaches.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WireField<'w> {
    Scalar(&'w Value),
    /// A scalar collection's values, in stored order.
    Scalars(&'w [Value]),
    /// A value object, or `None` where a nullable one holds none.
    ValueObject(Option<WireValueObject<'w>>),
    /// A collection of value objects, in stored order.
    ValueObjects(WireValueObjects<'w>),
    /// An As-Of Axis's endpoint: a start as an instant, an end as an
    /// instant or the open end.
    TemporalBound(TemporalBound),
    /// A to-one relationship's target, or `None` where it has none.
    ToOne(Option<&'w WireObject>),
    /// A to-many relationship's targets, in its declared order.
    ToMany(&'w [WireObject]),
}

/// Each field of `entity` with what `row` holds for it, in field order:
/// an absent field's value as null.
pub(super) fn fields<'r>(
    entity: EntityMetadata<'r>,
    row: &'r EntityRow,
) -> impl Iterator<Item = (&'r str, WireField<'r>)> {
    #[expect(
        clippy::expect_used,
        reason = "a Wire object is of a row-owning entity"
    )]
    let mapping = entity.mapping().expect("a Wire object's entity owns rows");
    (0..entity.field_count()).map(move |position| {
        let field = FieldPosition::new(position);
        let shape = mapping.shape(field);
        let value = row.row_value(entity, field).and_then(|held| match held {
            RowValue::Field(value) => wire_field(shape, value),
            RowValue::TemporalBound(bound) => Some(WireField::TemporalBound(bound)),
        });
        (
            shape.name(),
            value.unwrap_or(WireField::Scalar(&Value::Null)),
        )
    })
}

/// The Wire field of `value`, which a field of `shape` holds: none for a
/// value of another form than the shape's.
fn wire_field<'w>(shape: &'w FieldShape, value: &'w FieldValue) -> Option<WireField<'w>> {
    match (shape.form(), value) {
        (_, FieldValue::Scalar(value)) => Some(WireField::Scalar(value)),
        (_, FieldValue::Scalars(values)) => Some(WireField::Scalars(values)),
        (FieldForm::Document(shape), FieldValue::Document(document)) => {
            Some(WireField::ValueObject(
                document
                    .as_ref()
                    .map(|document| WireValueObject { shape, document }),
            ))
        }
        (FieldForm::Documents(shape), FieldValue::Documents(documents)) => {
            Some(WireField::ValueObjects(WireValueObjects {
                shape,
                documents,
            }))
        }
        _ => None,
    }
}

/// A value object's Wire value: each field that holds a value, by name, in
/// declaration order, a collection always. Keys its stored document holds
/// that no field declares take no part.
#[derive(Clone, Copy)]
pub struct WireValueObject<'w> {
    shape: &'w DocumentShape,
    document: &'w Document,
}

impl<'w> WireValueObject<'w> {
    /// The scalar value of the field named `field`; none where it holds no
    /// value, as for a name the value object does not declare.
    #[must_use]
    pub fn get(&self, field: &str) -> Option<&'w Value> {
        match self.field(field)? {
            WireField::Scalar(value) => Some(value),
            _ => None,
        }
    }

    /// The field named `name`, where it holds a value.
    #[must_use]
    pub fn field(&self, name: &str) -> Option<WireField<'w>> {
        self.iter()
            .find_map(|(field, value)| (field == name).then_some(value))
    }

    /// Each field that holds a value, with its name, in declaration order.
    pub fn iter(&self) -> impl Iterator<Item = (&'w str, WireField<'w>)> + use<'w> {
        self.shape
            .fields()
            .iter()
            .zip(self.document.fields())
            .filter_map(|(shape, value)| {
                wire_field(shape, value)
                    .filter(|field| {
                        !matches!(
                            field,
                            WireField::Scalar(Value::Null) | WireField::ValueObject(None)
                        )
                    })
                    .map(|field| (shape.name(), field))
            })
    }
}

impl PartialEq for WireValueObject<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.iter().eq(other.iter())
    }
}

impl fmt::Debug for WireValueObject<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_map().entries(self.iter()).finish()
    }
}

/// A collection of value objects' Wire values, in stored order.
#[derive(Clone, Copy)]
pub struct WireValueObjects<'w> {
    shape: &'w DocumentShape,
    documents: &'w [Document],
}

impl<'w> WireValueObjects<'w> {
    #[must_use]
    pub fn len(&self) -> usize {
        self.documents.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.documents.is_empty()
    }

    /// The value object at `index`, where the collection holds one.
    #[must_use]
    pub fn get(&self, index: usize) -> Option<WireValueObject<'w>> {
        let shape = self.shape;
        self.documents
            .get(index)
            .map(|document| WireValueObject { shape, document })
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = WireValueObject<'w>> + use<'w> {
        let shape = self.shape;
        self.documents
            .iter()
            .map(move |document| WireValueObject { shape, document })
    }
}

impl PartialEq for WireValueObjects<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.iter().eq(other.iter())
    }
}

impl fmt::Debug for WireValueObjects<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_list().entries(self.iter()).finish()
    }
}

impl WireObject {
    /// The scalar value of the attribute named `attribute`; none for an
    /// endpoint of a milestone's interval, which
    /// [`temporal_bound`](Self::temporal_bound) reads, and for a field that
    /// holds a collection or a value object, which [`field`](Self::field)
    /// reads.
    #[must_use]
    pub fn get(&self, attribute: &str) -> Option<&Value> {
        match self.field(attribute)? {
            WireField::Scalar(value) => Some(value),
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

    /// The field named `name`: an attribute, a value object, or a
    /// relationship the read included.
    #[must_use]
    pub fn field(&self, name: &str) -> Option<WireField<'_>> {
        self.iter()
            .find_map(|(field, value)| (field == name).then_some(value))
    }

    /// Each field's name and value: the fields in field order, then
    /// the concrete entity's canonical name under `_type` on a node of an
    /// inheritance family, then the included relationships.
    pub fn iter(&self) -> impl Iterator<Item = (&str, WireField<'_>)> {
        let entity = self.model.entity_by_id(self.entity);
        let wire_type = entity
            .wire_type()
            .map(|wire_type| (WIRE_TYPE_KEY, WireField::Scalar(wire_type)));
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
            Self::Scalar(value) => value.serialize(serializer),
            Self::Scalars(values) => serializer.collect_seq(values.iter()),
            Self::ValueObject(value_object) => value_object.serialize(serializer),
            Self::ValueObjects(value_objects) => value_objects.serialize(serializer),
            Self::TemporalBound(bound) => bound.serialize(serializer),
            Self::ToOne(target) => target.serialize(serializer),
            Self::ToMany(targets) => serializer.collect_seq(targets.iter()),
        }
    }
}

#[cfg(feature = "serde")]
impl serde::Serialize for WireValueObject<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_map(self.iter())
    }
}

#[cfg(feature = "serde")]
impl serde::Serialize for WireValueObjects<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.iter())
    }
}
