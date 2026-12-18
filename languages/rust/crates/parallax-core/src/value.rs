//! Neutral values: core's Neutral Types, Parallax's scalar type for each,
//! and the [`Value`] that carries one.

mod neutral_type;
mod scalar;

use std::cmp::Ordering;

pub use neutral_type::{NeutralType, NumericParameters};
pub(crate) use scalar::Refusal;
pub use scalar::{ConversionError, Date, Numeric, Time, Timestamp, Uuid};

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

#[cfg(test)]
mod tests;
