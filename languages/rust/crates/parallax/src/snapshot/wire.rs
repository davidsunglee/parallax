//! The Wire projection: a node's canonical Wire value, its object's
//! attributes and each relationship loaded at its entry nested under the
//! relationship's name.

use std::any::TypeId;
use std::fmt;
use std::sync::Arc;

use parallax_core::{
    DocumentShape, DocumentValue, DomainModel, EntityId, EntityMapping, EntityMetadata, EntityRow,
    FieldForm, FieldPosition, FieldShape, FieldValue, ObjectLocation, RowValue, TemporalBound,
    Value, WIRE_TYPE_KEY, WireFieldInput, WireInputs,
};

use super::SnapshotGraph;

impl SnapshotGraph {
    /// The Wire value of the tree position's entry at `entry`: its
    /// object's attributes, then each relationship the position includes
    /// that is loaded at the entry.
    pub(super) fn wire(self: &Arc<Self>, tree_position: u32, entry: u32) -> WireObject {
        let location = self.location(tree_position, entry);
        let arena = self.arena(location);
        let entity = self.model().entity_by_id(arena.entity);
        let row = if self.stored_row(location).is_some() {
            WireObjectRow::InSnapshot(Arc::clone(self), location)
        } else {
            WireObjectRow::Built(arena.objects.wire(location.object, entity))
        };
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

    /// The row the snapshot holds for the object at `location`: a Wire
    /// read's, never a Typed read's, whose arenas hold structs.
    fn stored_row(&self, location: ObjectLocation) -> Option<&EntityRow> {
        let objects = &self.arena(location).objects;
        let (row, _) = objects.object_as(location.object, TypeId::of::<EntityRow>())?;
        row.downcast_ref()
    }
}

/// An entity's canonical Wire value: each field's name and value, in field
/// order, then each relationship its read included at the node's path,
/// under the relationship's name.
#[derive(Clone)]
pub struct WireObject {
    model: DomainModel,
    entity: EntityId,
    row: WireObjectRow,
    related: Box<[(Arc<str>, Related)]>,
}

/// Each field's value, and the milestone's intervals: a Wire read's row
/// where its snapshot holds it, a Typed read's built from its struct.
///
/// A Wire read's row is shared rather than copied because the copy is
/// material: serving a Wire read of 1,000 roots with two included
/// relationships and value objects as JSON peaked at 8.6 MiB of heap above
/// its fetched rows with the copy and 5.2 MiB without, a 40% reduction,
/// while elapsed time fell by less than a tenth.
#[derive(Clone)]
enum WireObjectRow {
    InSnapshot(Arc<SnapshotGraph>, ObjectLocation),
    Built(EntityRow),
}

impl WireObjectRow {
    fn get(&self) -> &EntityRow {
        match self {
            Self::InSnapshot(graph, location) => {
                let row = graph.stored_row(*location);
                row.unwrap_or_else(|| unreachable!("a Wire read's snapshot holds its rows"))
            }
            Self::Built(row) => row,
        }
    }
}

#[derive(Clone)]
enum Related {
    One(Option<Box<WireObject>>),
    Many(Vec<WireObject>),
}

impl Related {
    fn field(&self) -> WireField<'_> {
        match self {
            Self::One(target) => WireField::ToOne(target.as_deref()),
            Self::Many(targets) => WireField::ToMany(targets),
        }
    }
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
    let mapping = mapping(entity);
    (0..entity.field_count())
        .map(move |position| field(mapping, entity, row, FieldPosition::new(position)))
}

fn mapping(entity: EntityMetadata<'_>) -> EntityMapping<'_> {
    #[expect(
        clippy::expect_used,
        reason = "a Wire object is of a row-owning entity"
    )]
    entity.mapping().expect("a Wire object's entity owns rows")
}

/// The name of the field at `position` with what `row` holds for it: an
/// absent field's value as null.
fn field<'r>(
    mapping: EntityMapping<'r>,
    entity: EntityMetadata<'r>,
    row: &'r EntityRow,
    position: FieldPosition,
) -> (&'r str, WireField<'r>) {
    let shape = mapping.shape(position);
    let value = row.row_value(entity, position).and_then(|held| match held {
        RowValue::Field(value) => wire_field(shape, value),
        RowValue::TemporalBound(bound) => Some(WireField::TemporalBound(bound)),
    });
    (
        shape.name(),
        value.unwrap_or(WireField::Scalar(&Value::Null)),
    )
}

/// What a write states for `value`, which a field of `shape` holds: a
/// value object as each of its fields that holds a value, and a nullable
/// one holding none as null.
fn input(shape: &FieldShape, value: &FieldValue) -> WireFieldInput {
    match (shape.form(), value) {
        (FieldForm::Document(shape), FieldValue::Document(Some(document))) => {
            inputs(shape, document).into()
        }
        (FieldForm::Documents(shape), FieldValue::Documents(documents)) => WireFieldInput::List(
            documents
                .iter()
                .map(|document| inputs(shape, document).into())
                .collect(),
        ),
        (_, FieldValue::Scalars(values)) => {
            WireFieldInput::List(values.iter().cloned().map(Into::into).collect())
        }
        (_, FieldValue::Scalar(value)) => value.clone().into(),
        _ => Value::Null.into(),
    }
}

/// The fields of `document`, a value object of `shape`, that hold a value,
/// as a write states them.
fn inputs(shape: &DocumentShape, document: &DocumentValue) -> WireInputs {
    shape
        .fields()
        .iter()
        .zip(document.fields())
        .filter(|(shape, value)| held(shape, value).is_some())
        .fold(WireInputs::default(), |inputs, (shape, value)| {
            inputs.set(shape.name(), input(shape, value))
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
    document: &'w DocumentValue,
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
        let position = self.shape.position(name)?;
        held(
            &self.shape.fields()[position],
            &self.document.fields()[position],
        )
    }

    /// Each field that holds a value, with its name, in declaration order.
    pub fn iter(&self) -> impl Iterator<Item = (&'w str, WireField<'w>)> + use<'w> {
        self.shape
            .fields()
            .iter()
            .zip(self.document.fields())
            .filter_map(|(shape, value)| held(shape, value).map(|field| (shape.name(), field)))
    }
}

/// The Wire field of `value`, which a value object's field of `shape`
/// holds: none where it holds no value.
fn held<'w>(shape: &'w FieldShape, value: &'w FieldValue) -> Option<WireField<'w>> {
    wire_field(shape, value).filter(|field| {
        !matches!(
            field,
            WireField::Scalar(Value::Null) | WireField::ValueObject(None)
        )
    })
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
    documents: &'w [DocumentValue],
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
    /// The Wire value of `row`, a complete row of `entity`, with no
    /// relationship.
    pub(super) fn built(model: &DomainModel, entity: EntityMetadata<'_>, row: EntityRow) -> Self {
        Self {
            model: model.clone(),
            entity: entity.id(),
            row: WireObjectRow::Built(row),
            related: Box::default(),
        }
    }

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

    /// The field named `name`: an attribute, a value object, `_type` on a
    /// node of an inheritance family, or a relationship the read included.
    #[must_use]
    pub fn field(&self, name: &str) -> Option<WireField<'_>> {
        let entity = self.model.entity_by_id(self.entity);
        if let Some(position) = entity.any_field_named(name) {
            return Some(field(mapping(entity), entity, self.row.get(), position).1);
        }
        if name == WIRE_TYPE_KEY {
            return entity.wire_type().map(WireField::Scalar);
        }
        self.related
            .iter()
            .find(|(related, _)| **related == *name)
            .map(|(_, related)| related.field())
    }

    /// The key and every field a write states, as this object holds them,
    /// in field order: each attribute neither read-only nor supplied by the
    /// framework, and each value object, a nullable one holding none stated
    /// as null. The interval's endpoints, `_type` and the included
    /// relationships take no part. The inputs carry no authority: an edit
    /// of the node this object projects writes them to its object, and with
    /// another key an insert writes them as a new one.
    #[must_use]
    pub fn editable_inputs(&self) -> WireInputs {
        let entity = self.model.entity_by_id(self.entity);
        let mapping = mapping(entity);
        let row = self.row.get();
        entity
            .fields()
            .enumerate()
            .filter(|(_, field)| field.in_writable_state())
            .map(|(position, _)| FieldPosition::new(position))
            .fold(WireInputs::default(), |inputs, position| {
                let shape = mapping.shape(position);
                let input = row
                    .get(position)
                    .map_or_else(|| Value::Null.into(), |value| input(shape, value));
                inputs.set(shape.name(), input)
            })
    }

    /// Each field's name and value: the fields in field order, then
    /// the concrete entity's canonical name under `_type` on a node of an
    /// inheritance family, then the included relationships.
    pub fn iter(&self) -> impl Iterator<Item = (&str, WireField<'_>)> {
        let entity = self.model.entity_by_id(self.entity);
        let wire_type = entity
            .wire_type()
            .map(|wire_type| (WIRE_TYPE_KEY, WireField::Scalar(wire_type)));
        let related = self
            .related
            .iter()
            .map(|(name, related)| (&**name, related.field()));
        fields(entity, self.row.get())
            .chain(wire_type)
            .chain(related)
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
