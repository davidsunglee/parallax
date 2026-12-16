use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fmt;
use std::hash::{Hash, Hasher};

use crate::model::{EntityId, EntityMetadata, MemberPosition};
use crate::neutral_type::NeutralType;
use crate::port::NativeCell;
use crate::temporal_read::{TemporalBound, TemporalIntervals, axis_members};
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
    /// member: a float's zero positive, and a numeric at its declared scale.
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
/// or join member holds integers, text or UUIDs, which hash by value, and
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

/// An object's identity: its entity and its primary-key values, in key
/// order.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ObjectKey {
    entity: EntityId,
    values: Box<[Value]>,
}

impl ObjectKey {
    /// The key of the object `row` states, read from the entity's key
    /// members, or none where the row omits one.
    pub(crate) fn of(entity: EntityMetadata<'_>, row: &EntityRow) -> Option<Self> {
        Self::read(entity, |member| row.get(member).cloned().ok_or(())).ok()
    }

    /// The key of the object whose key members hold what `value` reads.
    pub(crate) fn read<E>(
        entity: EntityMetadata<'_>,
        value: impl FnMut(MemberPosition) -> Result<Value, E>,
    ) -> Result<Self, E> {
        Ok(Self {
            entity: entity.id(),
            values: entity.key_members().map(value).collect::<Result<_, _>>()?,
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
pub(crate) struct FamilyKey(ObjectKey);

/// A key holds no float, so equality is reflexive.
impl Eq for ObjectKey {}

/// A key hashes each of its values as a [`KeyValue`] is hashed.
impl Hash for ObjectKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.entity.hash(state);
        self.values.iter().for_each(|value| hash_key(value, state));
    }
}

impl fmt::Display for ObjectKey {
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

/// One entity's data, each member present or absent: a value for each
/// present member, in member order. A read row has every member present but
/// its As-Of Axes' endpoints, which a stored milestone's intervals hold; a
/// write's row holds only the members it states.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct EntityRow {
    present: MemberMask,
    values: Box<[Value]>,
    /// How many members the row spans: as many as it was collected from
    /// positionally, else up to its last present member.
    span: usize,
    /// A stored milestone's intervals; none for a row of an entity with no
    /// As-Of Axis and for a row no read or flush answered.
    intervals: Option<TemporalIntervals>,
}

/// What a row holds for one member: a value, or one of its milestone's
/// endpoints, a start as an instant.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RowValue<'r> {
    Value(&'r Value),
    TemporalBound(TemporalBound),
}

/// What a fetched cell holds for one member, as the provider read it and
/// validated no further: a value, or an As-Of Axis end, which no value space
/// holds. A row's members are compared and a stream's continuation is bound
/// back through it; [`RowValue`] lends a decoded row's members instead. A
/// continuation holds a cell the provider cannot read as its member's type
/// undecoded.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum StoredValue {
    Value(Value),
    TemporalBound(TemporalBound),
    Native(NativeCell),
}

impl StoredValue {
    /// The value the cell holds; none for an axis end or an undecoded cell.
    pub(crate) fn value(&self) -> Option<&Value> {
        match self {
            Self::Value(value) => Some(value),
            Self::TemporalBound(_) | Self::Native(_) => None,
        }
    }

    /// The axis end the cell holds; none for a value or an undecoded cell.
    pub(crate) fn temporal_bound(&self) -> Option<TemporalBound> {
        match self {
            Self::TemporalBound(bound) => Some(*bound),
            Self::Value(_) | Self::Native(_) => None,
        }
    }

    /// Whether the cell holds a null.
    pub(crate) fn is_null(&self) -> bool {
        matches!(self.value(), Some(Value::Null))
    }
}

impl EntityRow {
    /// Each member's value, absent ones as `None`, in member order: as many
    /// as a row collected from `Option`s was given, or up to the last
    /// present member of a row collected from members. A row a read or an
    /// insertion answered holds every member's.
    pub fn values(&self) -> impl ExactSizeIterator<Item = Option<&Value>> {
        (0..self.span).map(|member| self.get(MemberPosition::new(member)))
    }

    /// The value of `member`, if it is present. An endpoint of an As-Of
    /// Axis is never present: [`EntityRow::row_value`] reads it.
    #[must_use]
    pub fn get(&self, member: MemberPosition) -> Option<&Value> {
        self.present.rank(member).map(|index| &self.values[index])
    }

    /// The stored milestone's intervals, where the row holds one.
    #[must_use]
    pub fn intervals(&self) -> Option<&TemporalIntervals> {
        self.intervals.as_ref()
    }

    /// What the row holds for `member` of `entity`: a present member's
    /// value, or the endpoint of the milestone's interval it names.
    #[must_use]
    pub fn row_value(
        &self,
        entity: EntityMetadata<'_>,
        member: MemberPosition,
    ) -> Option<RowValue<'_>> {
        let endpoint = axis_members(entity).find_map(|axis| {
            let interval = || self.intervals?.interval(axis.dimension);
            if axis.start == member {
                Some(interval().map(|interval| TemporalBound::At(interval.start())))
            } else if axis.end == member {
                Some(interval().map(|interval| interval.end()))
            } else {
                None
            }
        });
        match endpoint {
            Some(bound) => bound.map(RowValue::TemporalBound),
            None => self.get(member).map(RowValue::Value),
        }
    }
}

impl EntityRow {
    /// The members present.
    pub(crate) fn members(&self) -> &MemberMask {
        &self.present
    }

    /// Each present member and its value, in member order.
    pub(crate) fn present(&self) -> impl Iterator<Item = (MemberPosition, &Value)> {
        self.present.members().zip(&self.values)
    }

    /// This row holding the stored milestone's `intervals`: what a struct's
    /// framework-owned values give the row it writes.
    #[doc(hidden)]
    #[must_use]
    pub fn with_intervals(self, intervals: Option<TemporalIntervals>) -> Self {
        Self { intervals, ..self }
    }

    /// This row with `member` present, holding `value`.
    pub(crate) fn with(mut self, member: MemberPosition, value: Value) -> Self {
        self.overlay(&std::iter::once((member, value)).collect());
        self
    }

    /// Folds `over` into this row: every member either holds present,
    /// holding `over`'s value where both do.
    pub(crate) fn overlay(&mut self, over: &Self) {
        let present = self.present.union(&over.present);
        let values = present
            .members()
            .map(|member| over.get(member).or_else(|| self.get(member)).cloned())
            .map(|value| value.unwrap_or_else(|| unreachable!()))
            .collect();
        let span = self.span.max(over.span);
        *self = Self {
            present,
            values,
            span,
            intervals: over.intervals.or(self.intervals),
        };
    }

    /// This row without each member `drop` names.
    pub(crate) fn without(self, drop: impl Fn(MemberPosition) -> bool) -> Self {
        let intervals = self.intervals;
        self.present
            .members()
            .zip(self.values)
            .filter(|(member, _)| !drop(*member))
            .collect::<Self>()
            .with_intervals(intervals)
    }
}

/// The row of each member's value, absent ones as `None`, in member order.
impl FromIterator<Option<Value>> for EntityRow {
    fn from_iter<I: IntoIterator<Item = Option<Value>>>(values: I) -> Self {
        let values: Vec<Option<Value>> = values.into_iter().collect();
        Self {
            span: values.len(),
            ..values
                .into_iter()
                .enumerate()
                .filter_map(|(position, value)| {
                    value.map(|value| (MemberPosition::new(position), value))
                })
                .collect()
        }
    }
}

/// The row of the members given, in any order, a member given twice
/// holding its last value.
impl FromIterator<(MemberPosition, Value)> for EntityRow {
    fn from_iter<I: IntoIterator<Item = (MemberPosition, Value)>>(members: I) -> Self {
        let members: BTreeMap<usize, (MemberPosition, Value)> = members
            .into_iter()
            .map(|(member, value)| (member.index(), (member, value)))
            .collect();
        Self {
            present: members.values().map(|(member, _)| *member).collect(),
            span: members.keys().next_back().map_or(0, |last| last + 1),
            values: members.into_values().map(|(_, value)| value).collect(),
            intervals: None,
        }
    }
}

/// A set of an entity's members, as one bit for each member position.
/// Equal sets are equal masks, however they were built.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub(crate) struct MemberMask(Box<[u64]>);

impl MemberMask {
    pub(crate) fn contains(&self, member: MemberPosition) -> bool {
        let (word, bit) = (member.index() / 64, member.index() % 64);
        self.0.get(word).is_some_and(|bits| bits & (1 << bit) != 0)
    }

    /// The members the mask holds, in member order.
    pub(crate) fn members(&self) -> impl Iterator<Item = MemberPosition> + '_ {
        self.0.iter().enumerate().flat_map(|(word, &bits)| {
            (0..64)
                .filter(move |bit| bits & (1 << bit) != 0)
                .map(move |bit| MemberPosition::new(word * 64 + bit))
        })
    }

    /// How many of the mask's members precede `member`, which is the index
    /// of its value among values held in member order; none where the mask
    /// does not hold it.
    pub(crate) fn rank(&self, member: MemberPosition) -> Option<usize> {
        self.contains(member).then(|| {
            let (word, bit) = (member.index() / 64, member.index() % 64);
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

impl FromIterator<MemberPosition> for MemberMask {
    fn from_iter<I: IntoIterator<Item = MemberPosition>>(members: I) -> Self {
        let words = members
            .into_iter()
            .fold(Vec::<u64>::new(), |mut words, member| {
                let (word, bit) = (member.index() / 64, member.index() % 64);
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
