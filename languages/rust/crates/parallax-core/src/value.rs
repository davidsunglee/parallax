use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fmt;
use std::hash::{Hash, Hasher};

use crate::model::{EntityId, EntityMetadata, FieldPosition};
use crate::neutral_type::NeutralType;
use crate::port::NativeCell;
use crate::temporal_read::{TemporalBound, TemporalIntervals, axis_fields};
use crate::value_types::{Date, Numeric, Time, Timestamp, Uuid};

/// A managed value: core's carrier for one cell or one bind at the database
/// port.
///
/// The declaration that reads or writes a value names its Neutral Type, and
/// that declaration is the authority: the variant never decides the type.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Boolean(bool),
    Int32(i32),
    Int64(i64),
    Float32(f32),
    Float64(f64),
    Numeric(Numeric),
    String(String),
    Bytes(Vec<u8>),
    Date(Date),
    Time(Time),
    Timestamp(Timestamp),
    Uuid(Uuid),
}

impl Value {
    /// The value as `neutral_type`'s value space spells it, where it is a
    /// field: a float's zero positive, and a numeric at its declared scale.
    #[must_use]
    pub fn canonical(self, neutral_type: NeutralType) -> Self {
        match (self, neutral_type) {
            (Self::Numeric(numeric), NeutralType::Numeric(declared)) => {
                let rescaled = numeric.rescaled(declared.scale());
                Self::Numeric(rescaled.unwrap_or(numeric))
            }
            (value, _) => value.zero_positive(),
        }
    }

    /// The instant a Timestamp value holds; none for any other value.
    pub(crate) const fn timestamp(&self) -> Option<Timestamp> {
        match *self {
            Self::Timestamp(instant) => Some(instant),
            _ => None,
        }
    }

    /// The value with a float's zero positive: the one value its value
    /// space holds for both of the zeros a float can carry.
    fn zero_positive(self) -> Self {
        match self {
            Self::Float32(float) => Self::Float32(if float == 0.0 { 0.0 } else { float }),
            Self::Float64(float) => Self::Float64(if float == 0.0 { 0.0 } else { float }),
            value => value,
        }
    }

    /// The value as its value space holds it, with a float's zero positive,
    /// or `None` for a float that is not finite, which no value space holds.
    pub(crate) fn admitted(self) -> Option<Self> {
        let finite = match &self {
            Self::Float32(float) => float.is_finite(),
            Self::Float64(float) => float.is_finite(),
            _ => true,
        };
        finite.then(|| self.zero_positive())
    }

    /// The value as a member of `neutral_type`'s value space holds it, or
    /// why it is none: core's managed membership, which no null passes. A
    /// float's zero is positive and a numeric takes its declared scale.
    pub(crate) fn admitted_as(self, neutral_type: NeutralType) -> Result<Self, Inadmissible> {
        match (self, neutral_type) {
            (Self::Numeric(numeric), NeutralType::Numeric(declared)) => numeric
                .rescaled(declared.scale())
                .filter(|numeric| numeric.precision() <= declared.precision())
                .map(Self::Numeric)
                .ok_or(Inadmissible::OutOfSpace),
            (value, neutral_type) if value.is_of(neutral_type) => {
                value.admitted().ok_or(Inadmissible::OutOfSpace)
            }
            _ => Err(Inadmissible::TypeMismatch),
        }
    }

    /// How the value orders against `other`, where both carry one type's
    /// values and that type orders them: `None` for values of two types, a
    /// null, or a float that is not a number.
    pub(crate) fn ordering(&self, other: &Self) -> Option<Ordering> {
        match (self, other) {
            (Self::Boolean(left), Self::Boolean(right)) => Some(left.cmp(right)),
            (Self::Int32(left), Self::Int32(right)) => Some(left.cmp(right)),
            (Self::Int64(left), Self::Int64(right)) => Some(left.cmp(right)),
            (Self::Float32(left), Self::Float32(right)) => left.partial_cmp(right),
            (Self::Float64(left), Self::Float64(right)) => left.partial_cmp(right),
            (Self::Numeric(left), Self::Numeric(right)) => Some(left.cmp(right)),
            (Self::String(left), Self::String(right)) => Some(left.cmp(right)),
            (Self::Bytes(left), Self::Bytes(right)) => Some(left.cmp(right)),
            (Self::Date(left), Self::Date(right)) => Some(left.cmp(right)),
            (Self::Time(left), Self::Time(right)) => Some(left.cmp(right)),
            (Self::Timestamp(left), Self::Timestamp(right)) => Some(left.cmp(right)),
            (Self::Uuid(left), Self::Uuid(right)) => Some(left.cmp(right)),
            _ => None,
        }
    }

    /// Whether the value's variant carries `neutral_type`'s values.
    fn is_of(&self, neutral_type: NeutralType) -> bool {
        matches!(
            (self, neutral_type),
            (Self::Boolean(_), NeutralType::Boolean)
                | (Self::Int32(_), NeutralType::Int32)
                | (Self::Int64(_), NeutralType::Int64)
                | (Self::Float32(_), NeutralType::Float32)
                | (Self::Float64(_), NeutralType::Float64)
                | (Self::String(_), NeutralType::String)
                | (Self::Bytes(_), NeutralType::Bytes)
                | (Self::Date(_), NeutralType::Date)
                | (Self::Time(_), NeutralType::Time)
                | (Self::Timestamp(_), NeutralType::Timestamp)
                | (Self::Uuid(_), NeutralType::Uuid)
        )
    }
}

/// Why a value is no member of a Neutral Type's value space.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Inadmissible {
    /// The value's variant carries another type's values.
    TypeMismatch,
    /// The value is of the type and outside its value space: a float that is
    /// not finite, or a numeric its declared precision and scale cannot hold.
    OutOfSpace,
}

macro_rules! values_from {
    ($($from:ty => $variant:ident),* $(,)?) => {
        $(
            impl From<$from> for Value {
                fn from(value: $from) -> Self {
                    Self::$variant(value.into())
                }
            }
        )*
    };
}

values_from! {
    bool => Boolean,
    i32 => Int32,
    i64 => Int64,
    f32 => Float32,
    f64 => Float64,
    Numeric => Numeric,
    String => String,
    &str => String,
    Vec<u8> => Bytes,
    &[u8] => Bytes,
    Date => Date,
    Time => Time,
    Timestamp => Timestamp,
    Uuid => Uuid,
}

/// A value as a key or a join compares it: equal values are one key. A key
/// or join field holds integers, text or UUIDs, which hash by value, and
/// never a float, so equality is reflexive; any other value hashes by its
/// kind alone, which equality still tells apart.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct KeyValue(pub(crate) Value);

impl Eq for KeyValue {}

impl Hash for KeyValue {
    fn hash<H: Hasher>(&self, state: &mut H) {
        hash_key(&self.0, state);
    }
}

/// An object's identity within its model: its entity, by the id the model
/// gives it, and its primary-key values, in key order.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ModelObjectKey {
    entity: EntityId,
    values: Box<[Value]>,
}

impl ModelObjectKey {
    /// The key of the object `row` states, read from the entity's key
    /// fields, or none where the row omits one.
    pub(crate) fn of(entity: EntityMetadata<'_>, row: &EntityRow) -> Option<Self> {
        Self::read(entity, |field| row.scalar(field).cloned().ok_or(())).ok()
    }

    /// The key of the object whose key fields hold what `value` reads.
    pub(crate) fn read<E>(
        entity: EntityMetadata<'_>,
        value: impl FnMut(FieldPosition) -> Result<Value, E>,
    ) -> Result<Self, E> {
        Ok(Self {
            entity: entity.id(),
            values: entity.key_fields().map(value).collect::<Result<_, _>>()?,
        })
    }

    pub(crate) fn entity(&self) -> EntityId {
        self.entity
    }

    /// The key's values, in key order.
    pub(crate) fn values(&self) -> &[Value] {
        &self.values
    }

    /// The object the key names by its Inheritance Family's key, whichever
    /// concrete entity of that family it names. `entity` is any entity of
    /// the key's model.
    pub(crate) fn family(&self, entity: EntityMetadata<'_>) -> FamilyKey {
        FamilyKey(Self {
            entity: entity.entity_by_id(self.entity).family_root().id(),
            values: self.values.clone(),
        })
    }
}

/// One object by its Inheritance Family's key: its key values under the
/// family's root, whose entities share one key space, so two entities of one
/// family sharing a key value name one object and two unrelated entities
/// never do.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct FamilyKey(ModelObjectKey);

/// A key holds no float, so equality is reflexive.
impl Eq for ModelObjectKey {}

/// A key hashes each of its values as a [`KeyValue`] is hashed.
impl Hash for ModelObjectKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.entity.hash(state);
        self.values.iter().for_each(|value| hash_key(value, state));
    }
}

impl fmt::Display for ModelObjectKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_list().entries(self.values.iter()).finish()
    }
}

fn hash_key<H: Hasher>(value: &Value, state: &mut H) {
    let integer = match value {
        Value::Int32(key) => Some(i64::from(*key)),
        Value::Int64(key) => Some(*key),
        _ => None,
    };
    let text = match value {
        Value::String(key) => Some(key.as_str()),
        _ => None,
    };
    let uuid = match value {
        Value::Uuid(key) => Some(key),
        _ => None,
    };
    (std::mem::discriminant(value), integer, text, uuid).hash(state);
}

/// What one field holds: a scalar, a scalar collection's values, one value
/// object or none, or a collection of value objects, each as the field's
/// declared form holds it.
#[derive(Debug, Clone, PartialEq)]
pub enum FieldValue {
    /// A scalar attribute's value, [`Value::Null`] where it has none.
    Scalar(Value),
    /// A scalar collection's values, in order, none of them null.
    Scalars(Box<[Value]>),
    /// One value object, or none.
    Document(Option<Document>),
    /// A collection of value objects, in order.
    Documents(Box<[Document]>),
}

/// One value object: each field's value, in its shape's field order, and
/// the stored document's keys no field declares, which a write that keeps
/// the value object writes back after its fields.
#[derive(Debug, Clone, PartialEq)]
pub struct Document {
    fields: Box<[FieldValue]>,
    undeclared: Option<Box<UndeclaredKeys>>,
}

/// A stored document's keys that no field of its shape declares, each with
/// its value as the stored JSON text, in key order. Two compare equal as
/// stored JSON does, by the codec's persisted equality.
#[derive(Debug, Clone)]
pub(crate) struct UndeclaredKeys(Box<[(Box<str>, Box<str>)]>);

impl UndeclaredKeys {
    /// The keys `keys` gives, each with its value's JSON text, or none
    /// where it gives none.
    pub(crate) fn of(keys: Vec<(Box<str>, Box<str>)>) -> Option<Box<Self>> {
        let mut keys = keys;
        keys.sort_unstable_by(|left, right| left.0.cmp(&right.0));
        (!keys.is_empty()).then(|| Box::new(Self(keys.into())))
    }

    /// Each key and its value's JSON text, in key order.
    pub(crate) fn entries(&self) -> impl Iterator<Item = (&str, &str)> {
        self.0.iter().map(|(key, value)| (&**key, &**value))
    }
}

impl FieldValue {
    /// The scalar the field holds; none for a field of another form.
    #[must_use]
    pub fn scalar(&self) -> Option<&Value> {
        match self {
            Self::Scalar(value) => Some(value),
            Self::Scalars(_) | Self::Document(_) | Self::Documents(_) => None,
        }
    }

    /// Whether a value object the field holds, at any depth, kept keys no
    /// field of its shape declares.
    pub(crate) fn holds_undeclared(&self) -> bool {
        match self {
            Self::Document(document) => document.iter().any(Document::holds_undeclared),
            Self::Documents(documents) => documents.iter().any(Document::holds_undeclared),
            Self::Scalar(_) | Self::Scalars(_) => false,
        }
    }

    /// Whether the two hold the same declared content at every depth,
    /// leaving the keys no field declares aside: whether assigning one
    /// where the other is stored changes a declared value.
    #[must_use]
    pub fn eq_ignoring_undeclared(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Document(left), Self::Document(right)) => match (left, right) {
                (Some(left), Some(right)) => left.eq_ignoring_undeclared(right),
                (None, None) => true,
                _ => false,
            },
            (Self::Documents(left), Self::Documents(right)) => {
                left.len() == right.len()
                    && left
                        .iter()
                        .zip(right.iter())
                        .all(|(left, right)| left.eq_ignoring_undeclared(right))
            }
            _ => self == other,
        }
    }
}

impl From<Value> for FieldValue {
    fn from(value: Value) -> Self {
        Self::Scalar(value)
    }
}

impl Document {
    /// The value object whose fields hold `fields`, in its shape's field
    /// order, and no key its shape does not declare.
    #[must_use]
    pub fn new(fields: impl Into<Box<[FieldValue]>>) -> Self {
        Self {
            fields: fields.into(),
            undeclared: None,
        }
    }

    pub(crate) fn into_parts(self) -> (Box<[FieldValue]>, Option<Box<UndeclaredKeys>>) {
        (self.fields, self.undeclared)
    }

    pub(crate) fn with_undeclared(self, undeclared: Option<Box<UndeclaredKeys>>) -> Self {
        Self { undeclared, ..self }
    }

    /// Each field's value, in its shape's field order: its scalar
    /// attributes', then its nested value objects'.
    #[must_use]
    pub fn fields(&self) -> &[FieldValue] {
        &self.fields
    }

    /// The value object's fields, each moved out, in its shape's field
    /// order.
    #[must_use]
    pub fn into_fields(self) -> Box<[FieldValue]> {
        self.fields
    }

    /// The stored document's keys no field declares, where it had any.
    pub(crate) fn undeclared(&self) -> Option<&UndeclaredKeys> {
        self.undeclared.as_deref()
    }

    /// Whether the value object, or one nested in it, kept keys no field
    /// of its shape declares.
    fn holds_undeclared(&self) -> bool {
        self.undeclared.is_some() || self.fields.iter().any(FieldValue::holds_undeclared)
    }

    /// Whether the two hold the same declared content at every depth,
    /// leaving the keys no field declares aside.
    #[must_use]
    pub fn eq_ignoring_undeclared(&self, other: &Self) -> bool {
        self.fields.len() == other.fields.len()
            && self
                .fields
                .iter()
                .zip(other.fields.iter())
                .all(|(left, right)| left.eq_ignoring_undeclared(right))
    }
}

/// One entity's data, each field present or absent: a value for each
/// present field, in field order. A read row has every field present but
/// its As-Of Axes' endpoints, which a stored milestone's intervals hold; a
/// write's row holds only the fields it states.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct EntityRow {
    present: FieldMask,
    values: Box<[FieldValue]>,
    /// How many fields the row spans: as many as it was collected from
    /// positionally, else up to its last present field.
    span: usize,
    /// A stored milestone's intervals; none for a row of an entity with no
    /// As-Of Axis and for a row no read or flush answered.
    intervals: Option<TemporalIntervals>,
    /// The keys no field declares at the root of the shared document a
    /// read decoded the row from, which a temporal successor writes back
    /// after its fields; a row's value objects keep their own.
    undeclared: Option<Box<UndeclaredKeys>>,
}

/// What a row holds for one field: a value of the field's form, or one of
/// its milestone's endpoints, a start as an instant.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RowValue<'r> {
    Field(&'r FieldValue),
    TemporalBound(TemporalBound),
}

/// What a fetched cell holds for one field, as the provider read it and
/// validated no further: a value, an As-Of Axis end, which no value space
/// holds, or a structured column's JSON text, none for SQL NULL. A row's
/// fields are compared and a stream's continuation is bound back through
/// it; [`RowValue`] lends a decoded row's fields instead. A continuation
/// holds a cell the provider cannot read as its field's type undecoded.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum FetchedCell {
    Value(Value),
    TemporalBound(TemporalBound),
    Native(NativeCell),
    Json(Option<Box<str>>),
}

impl FetchedCell {
    /// The value the cell holds; none for an axis end, an undecoded cell or
    /// a structured column's text.
    pub(crate) fn value(&self) -> Option<&Value> {
        match self {
            Self::Value(value) => Some(value),
            Self::TemporalBound(_) | Self::Native(_) | Self::Json(_) => None,
        }
    }

    /// The axis end the cell holds; none for any other cell.
    pub(crate) fn temporal_bound(&self) -> Option<TemporalBound> {
        match self {
            Self::TemporalBound(bound) => Some(*bound),
            Self::Value(_) | Self::Native(_) | Self::Json(_) => None,
        }
    }

    /// Whether the cell holds a null.
    pub(crate) fn is_null(&self) -> bool {
        matches!(self.value(), Some(Value::Null))
    }
}

impl EntityRow {
    /// Each field's value, absent ones as `None`, in field order: as many
    /// as a row collected from `Option`s was given, or up to the last
    /// present field of a row collected from fields. A row a read or an
    /// insertion answered holds every field's.
    pub fn values(&self) -> impl ExactSizeIterator<Item = Option<&FieldValue>> {
        (0..self.span).map(|field| self.get(FieldPosition::new(field)))
    }

    /// The value of `field`, if it is present. An endpoint of an As-Of
    /// Axis is never present: [`EntityRow::row_value`] reads it.
    #[must_use]
    pub fn get(&self, field: FieldPosition) -> Option<&FieldValue> {
        self.present.rank(field).map(|index| &self.values[index])
    }

    /// The scalar `field` holds, if it is present and a scalar attribute:
    /// a key's, a version's or a join field's.
    #[must_use]
    pub fn scalar(&self, field: FieldPosition) -> Option<&Value> {
        self.get(field).and_then(FieldValue::scalar)
    }

    /// The stored milestone's intervals, where the row holds one.
    #[must_use]
    pub fn intervals(&self) -> Option<&TemporalIntervals> {
        self.intervals.as_ref()
    }

    /// What the row holds for `field` of `entity`: a present field's
    /// value, or the endpoint of the milestone's interval it names.
    #[must_use]
    pub fn row_value(
        &self,
        entity: EntityMetadata<'_>,
        field: FieldPosition,
    ) -> Option<RowValue<'_>> {
        let endpoint = axis_fields(entity).find_map(|axis| {
            let interval = || self.intervals?.interval(axis.dimension);
            if axis.start == field {
                Some(interval().map(|interval| TemporalBound::At(interval.start())))
            } else if axis.end == field {
                Some(interval().map(|interval| interval.end()))
            } else {
                None
            }
        });
        match endpoint {
            Some(bound) => bound.map(RowValue::TemporalBound),
            None => self.get(field).map(RowValue::Field),
        }
    }
}

impl EntityRow {
    /// The fields present.
    pub(crate) fn fields(&self) -> &FieldMask {
        &self.present
    }

    /// Each present field and its value, in field order.
    pub(crate) fn present(&self) -> impl Iterator<Item = (FieldPosition, &FieldValue)> {
        self.present.fields().zip(&self.values)
    }

    /// The keys no field declares at the root of the shared document the
    /// row was read from, where it had any.
    pub(crate) fn undeclared(&self) -> Option<&UndeclaredKeys> {
        self.undeclared.as_deref()
    }

    /// This row holding `undeclared` as its shared document's keys no
    /// field declares.
    pub(crate) fn with_undeclared(self, undeclared: Option<Box<UndeclaredKeys>>) -> Self {
        Self { undeclared, ..self }
    }

    /// This row, a struct's, holding the stored state its read retained
    /// beside the struct: each value object that kept keys no field
    /// declares, and the shared document's own such keys.
    #[doc(hidden)]
    #[must_use]
    pub fn retaining(mut self, retained: Option<&Self>) -> Self {
        if let Some(retained) = retained {
            self.overlay(retained);
        }
        self
    }

    /// This row holding the stored milestone's `intervals`: what a struct's
    /// framework-owned values give the row it writes.
    #[doc(hidden)]
    #[must_use]
    pub fn with_intervals(self, intervals: Option<TemporalIntervals>) -> Self {
        Self { intervals, ..self }
    }

    /// This row with `field` present, holding `value`.
    pub(crate) fn with(mut self, field: FieldPosition, value: impl Into<FieldValue>) -> Self {
        self.overlay(&std::iter::once((field, value.into())).collect());
        self
    }

    /// Folds `over` into this row: every field either holds present,
    /// holding `over`'s value where both do.
    pub(crate) fn overlay(&mut self, over: &Self) {
        let present = self.present.union(&over.present);
        let values = present
            .fields()
            .map(|field| over.get(field).or_else(|| self.get(field)).cloned())
            .map(|value| value.unwrap_or_else(|| unreachable!()))
            .collect();
        let span = self.span.max(over.span);
        *self = Self {
            present,
            values,
            span,
            intervals: over.intervals.or(self.intervals),
            undeclared: over.undeclared.clone().or_else(|| self.undeclared.take()),
        };
    }

    /// This row without each field `drop` names.
    pub(crate) fn without(self, drop: impl Fn(FieldPosition) -> bool) -> Self {
        let Self {
            present,
            values,
            intervals,
            undeclared,
            ..
        } = self;
        present
            .fields()
            .zip(values)
            .filter(|(field, _)| !drop(*field))
            .collect::<Self>()
            .with_intervals(intervals)
            .with_undeclared(undeclared)
    }
}

/// The row of each field's value, absent ones as `None`, in field order.
impl FromIterator<Option<FieldValue>> for EntityRow {
    fn from_iter<I: IntoIterator<Item = Option<FieldValue>>>(values: I) -> Self {
        let values: Vec<Option<FieldValue>> = values.into_iter().collect();
        Self {
            span: values.len(),
            ..values
                .into_iter()
                .enumerate()
                .filter_map(|(position, value)| {
                    value.map(|value| (FieldPosition::new(position), value))
                })
                .collect()
        }
    }
}

/// The row of each scalar field's value, absent ones as `None`, in field
/// order.
impl FromIterator<Option<Value>> for EntityRow {
    fn from_iter<I: IntoIterator<Item = Option<Value>>>(values: I) -> Self {
        values
            .into_iter()
            .map(|value| value.map(FieldValue::Scalar))
            .collect()
    }
}

/// The row of the fields given, in any order, a field given twice
/// holding its last value.
impl FromIterator<(FieldPosition, FieldValue)> for EntityRow {
    fn from_iter<I: IntoIterator<Item = (FieldPosition, FieldValue)>>(fields: I) -> Self {
        let fields: BTreeMap<usize, (FieldPosition, FieldValue)> = fields
            .into_iter()
            .map(|(field, value)| (field.index(), (field, value)))
            .collect();
        Self {
            present: fields.values().map(|(field, _)| *field).collect(),
            span: fields.keys().next_back().map_or(0, |last| last + 1),
            values: fields.into_values().map(|(_, value)| value).collect(),
            intervals: None,
            undeclared: None,
        }
    }
}

/// The row of the scalar fields given, in any order, a field given twice
/// holding its last value.
impl FromIterator<(FieldPosition, Value)> for EntityRow {
    fn from_iter<I: IntoIterator<Item = (FieldPosition, Value)>>(fields: I) -> Self {
        fields
            .into_iter()
            .map(|(field, value)| (field, FieldValue::Scalar(value)))
            .collect()
    }
}

/// A set of an entity's fields, as one bit for each field position.
/// Equal sets are equal masks, however they were built.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub(crate) struct FieldMask(Box<[u64]>);

impl FieldMask {
    pub(crate) fn contains(&self, field: FieldPosition) -> bool {
        let (word, bit) = (field.index() / 64, field.index() % 64);
        self.0.get(word).is_some_and(|bits| bits & (1 << bit) != 0)
    }

    /// The fields the mask holds, in field order.
    pub(crate) fn fields(&self) -> impl Iterator<Item = FieldPosition> + '_ {
        self.0.iter().enumerate().flat_map(|(word, &bits)| {
            (0..64)
                .filter(move |bit| bits & (1 << bit) != 0)
                .map(move |bit| FieldPosition::new(word * 64 + bit))
        })
    }

    /// How many of the mask's fields precede `field`, which is the index
    /// of its value among values held in field order; none where the mask
    /// does not hold it.
    pub(crate) fn rank(&self, field: FieldPosition) -> Option<usize> {
        self.contains(field).then(|| {
            let (word, bit) = (field.index() / 64, field.index() % 64);
            let below: u32 = self.0[..word].iter().map(|bits| bits.count_ones()).sum();
            let within = (self.0[word] & ((1 << bit) - 1)).count_ones();
            (below + within) as usize
        })
    }

    pub(crate) fn union(&self, other: &Self) -> Self {
        let word = |mask: &Self, word: usize| mask.0.get(word).copied().unwrap_or(0);
        Self(
            (0..self.0.len().max(other.0.len()))
                .map(|index| word(self, index) | word(other, index))
                .collect(),
        )
    }
}

impl FromIterator<FieldPosition> for FieldMask {
    fn from_iter<I: IntoIterator<Item = FieldPosition>>(fields: I) -> Self {
        let words = fields
            .into_iter()
            .fold(Vec::<u64>::new(), |mut words, field| {
                let (word, bit) = (field.index() / 64, field.index() % 64);
                if words.len() <= word {
                    words.resize(word + 1, 0);
                }
                words[word] |= 1 << bit;
                words
            });
        Self(words.into())
    }
}

#[cfg(test)]
mod tests;
