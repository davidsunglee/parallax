//! One entity's data as reads deliver it and writes carry it: each field's
//! value, a fetched cell as the provider read it, and a set of fields.

use std::collections::BTreeMap;

use crate::document_codec::{FieldValue, UndeclaredKeys};
use crate::error::{Error, ErrorKind};
use crate::model::{EntityMetadata, FieldPosition};
use crate::port::NativeCell;
use crate::temporal_read::{TemporalBound, TemporalIntervals, axis_fields};
use crate::value::{ConversionError, Value};

/// One entity's data, each field present or absent: a value for each
/// present field, in field order. A read row has every field present but
/// its As-Of Axes' endpoints, which a stored milestone's intervals hold; a
/// write's row holds only the fields it states.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct EntityRow {
    present: FieldSet,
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

    /// The value of `field` of `entity`, null where it is absent, decoded by
    /// `decode`, which answers the conversion's failure for a value its type
    /// cannot hold.
    ///
    /// # Errors
    ///
    /// An [`ErrorKind::Usage`] error when `decode`'s type cannot hold the
    /// value.
    pub fn decoded<T>(
        &self,
        entity: EntityMetadata<'_>,
        field: FieldPosition,
        decode: impl FnOnce(FieldValue) -> Result<T, ConversionError>,
    ) -> Result<T, Error> {
        let value = self.get(field).cloned();
        let value = value.unwrap_or(FieldValue::Scalar(Value::Null));
        decode_field(entity, field, value, decode)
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

/// `value`, which `field` of `entity` holds, decoded by `decode`, or the
/// refusal of a value its type cannot hold.
pub(crate) fn decode_field<T>(
    entity: EntityMetadata<'_>,
    field: FieldPosition,
    value: FieldValue,
    decode: impl FnOnce(FieldValue) -> Result<T, ConversionError>,
) -> Result<T, Error> {
    decode(value).map_err(|failure| {
        let name = entity.field_at(field).name();
        Error::new(
            ErrorKind::Usage,
            "field-value-out-of-range",
            format!("the field {name} holds a value its field's type cannot hold: {failure}"),
        )
    })
}

impl EntityRow {
    /// The fields present.
    pub(crate) fn fields(&self) -> &FieldSet {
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
/// Equal sets are equal values, however they were built.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub(crate) struct FieldSet(Box<[u64]>);

impl FieldSet {
    pub(crate) fn contains(&self, field: FieldPosition) -> bool {
        let (word, bit) = (field.index() / 64, field.index() % 64);
        self.0.get(word).is_some_and(|bits| bits & (1 << bit) != 0)
    }

    /// The fields the set holds, in field order.
    pub(crate) fn fields(&self) -> impl Iterator<Item = FieldPosition> + '_ {
        self.0.iter().enumerate().flat_map(|(word, &bits)| {
            (0..64)
                .filter(move |bit| bits & (1 << bit) != 0)
                .map(move |bit| FieldPosition::new(word * 64 + bit))
        })
    }

    /// How many of the set's fields precede `field`, which is the index
    /// of its value among values held in field order; none where the set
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
        let word = |set: &Self, word: usize| set.0.get(word).copied().unwrap_or(0);
        Self(
            (0..self.0.len().max(other.0.len()))
                .map(|index| word(self, index) | word(other, index))
                .collect(),
        )
    }
}

impl FromIterator<FieldPosition> for FieldSet {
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
