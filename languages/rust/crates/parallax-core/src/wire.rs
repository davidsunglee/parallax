//! The Neutral Wire Codec: a serialized literal decoded by the Neutral Type a
//! field declares, and every managed value's one canonical spelling.

use std::fmt;
use std::fmt::Write as _;

use crate::value::NeutralType;
use crate::value::{Date, Refusal, Time, Timestamp, Value};

mod number;

pub use number::LiteralNumber;

/// Whether values of `neutral_type` equate and order as their canonical
/// spellings do, which a comparison of stored text can then read without
/// converting it.
pub(crate) fn orders_as_text(neutral_type: NeutralType) -> bool {
    matches!(
        neutral_type,
        NeutralType::String
            | NeutralType::Bytes
            | NeutralType::Date
            | NeutralType::Time
            | NeutralType::Timestamp
            | NeutralType::Uuid
    )
}
pub(crate) use number::{same_number, write_float};

/// A document's serialized literal: a non-null string, number or boolean,
/// not yet typed by the field it is compared with.
#[derive(Debug, Clone, PartialEq)]
pub enum Literal {
    Boolean(bool),
    Number(LiteralNumber),
    String(String),
}

/// One field's value as a Wire write states it: a scalar, a list of values
/// for a collection, or a value object's fields by name. The field the
/// value is stated for judges it when the write is awaited.
#[derive(Debug, Clone, PartialEq)]
pub enum WireFieldInput {
    Scalar(Value),
    List(Vec<WireFieldInput>),
    ValueObject(WireInputs),
}

/// The fields one Wire write states, each by name with its value, in the
/// order they were first stated and each name once.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WireInputs(Vec<(String, WireFieldInput)>);

/// A value object's fields as a Wire write states them. A nullable field
/// it omits holds no value, and a collection it omits is empty.
pub type WireValueObjectInput = WireInputs;

impl WireInputs {
    /// These inputs with `value` stated for the field named `field`. A
    /// field stated again keeps the place it was first stated and takes the
    /// later value.
    #[must_use]
    pub fn set(mut self, field: impl Into<String>, value: impl Into<WireFieldInput>) -> Self {
        let (field, value) = (field.into(), value.into());
        match self.0.iter_mut().find(|(name, _)| *name == field) {
            Some((_, stated)) => *stated = value,
            None => self.0.push((field, value)),
        }
        self
    }

    /// These inputs with each field of `inputs` stated as [`set`](Self::set)
    /// states it, in the order `inputs` holds them.
    #[must_use]
    pub fn set_all(self, inputs: WireInputs) -> Self {
        inputs
            .0
            .into_iter()
            .fold(self, |merged, (field, value)| merged.set(field, value))
    }

    /// Each stated field's name, in stated order.
    pub(crate) fn names(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(|(name, _)| name.as_str())
    }

    /// Each stated field's name and value, in stated order.
    pub(crate) fn into_fields(self) -> impl Iterator<Item = (String, WireFieldInput)> {
        self.0.into_iter()
    }
}

impl From<WireInputs> for WireFieldInput {
    fn from(value_object: WireInputs) -> Self {
        Self::ValueObject(value_object)
    }
}

impl From<Value> for WireFieldInput {
    fn from(value: Value) -> Self {
        Self::Scalar(value)
    }
}

macro_rules! wire_field_inputs_from {
    ($($from:ty),* $(,)?) => {
        $(
            impl From<$from> for WireFieldInput {
                fn from(value: $from) -> Self {
                    Self::Scalar(value.into())
                }
            }
        )*
    };
}

wire_field_inputs_from! {
    bool, i32, i64, f32, f64, crate::value::Numeric, String, &str, &[u8],
    Date, Time, Timestamp, crate::value::Uuid,
}

impl<T: Into<WireFieldInput>> From<Vec<T>> for WireFieldInput {
    fn from(values: Vec<T>) -> Self {
        Self::List(values.into_iter().map(Into::into).collect())
    }
}

impl<T: Into<WireFieldInput>, const N: usize> From<[T; N]> for WireFieldInput {
    fn from(values: [T; N]) -> Self {
        Self::List(values.into_iter().map(Into::into).collect())
    }
}

/// `None` states no value, as [`Value::Null`] does.
impl<T: Into<WireFieldInput>> From<Option<T>> for WireFieldInput {
    fn from(value: Option<T>) -> Self {
        value.map_or(Self::Scalar(Value::Null), Into::into)
    }
}

/// Why a literal decodes to no value of a declared type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiteralRefusal {
    /// The literal's carrier or text cannot denote the declared type.
    TypeMismatch,
    /// The literal has the type's shape and denotes no value of it.
    OutOfSpace,
}

impl LiteralRefusal {
    /// The code a serialized ingress reports the refusal under.
    #[must_use]
    pub fn code(self) -> &'static str {
        match self {
            Self::TypeMismatch => "neutral-literal-type-mismatch",
            Self::OutOfSpace => "neutral-literal-out-of-space",
        }
    }
}

impl fmt::Display for LiteralRefusal {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::TypeMismatch => "it cannot denote a value of the declared type",
            Self::OutOfSpace => "it denotes no value of the declared type",
        })
    }
}

impl Literal {
    /// The managed value the literal denotes at a field declared
    /// `declared`.
    ///
    /// # Errors
    ///
    /// The [`LiteralRefusal`] that says why it denotes none.
    pub fn decode(self, declared: NeutralType) -> Result<Value, LiteralRefusal> {
        use LiteralRefusal::TypeMismatch;
        let text = |parse: fn(&str) -> Option<Value>, literal: Self| match literal {
            Self::String(text) => parse(&text).ok_or(TypeMismatch),
            _ => Err(TypeMismatch),
        };
        match declared {
            NeutralType::Boolean => match self {
                Self::Boolean(boolean) => Ok(Value::Boolean(boolean)),
                _ => Err(TypeMismatch),
            },
            NeutralType::Int32 => self.number()?.exact_integer().map(Value::Int32),
            NeutralType::Int64 => self.number()?.exact_integer().map(Value::Int64),
            NeutralType::Float32 => self.number()?.nearest_f32().map(Value::Float32),
            NeutralType::Float64 => self.number()?.nearest_f64().map(Value::Float64),
            NeutralType::String => match self {
                Self::String(text) => Ok(Value::String(text)),
                _ => Err(TypeMismatch),
            },
            NeutralType::Numeric(_) => text(|text| text.parse().ok().map(Value::Numeric), self),
            NeutralType::Bytes => text(|text| bytes(text).map(Value::Bytes), self),
            NeutralType::Date => self.spelled(Date::parse).map(Value::Date),
            NeutralType::Time => self.spelled(Time::parse).map(Value::Time),
            NeutralType::Timestamp => self.spelled(Timestamp::parse).map(Value::Timestamp),
            NeutralType::Uuid => text(|text| text.parse().ok().map(Value::Uuid), self),
        }
    }

    /// The value a string spells in a grammar whose impossible spellings
    /// denote no value, as `2026-02-30` does.
    fn spelled<T>(self, parse: fn(&[u8]) -> Result<T, Refusal>) -> Result<T, LiteralRefusal> {
        match self {
            Self::String(text) => parse(text.as_bytes()).map_err(|refusal| match refusal {
                Refusal::Malformed => LiteralRefusal::TypeMismatch,
                Refusal::Impossible => LiteralRefusal::OutOfSpace,
            }),
            _ => Err(LiteralRefusal::TypeMismatch),
        }
    }

    fn number(self) -> Result<LiteralNumber, LiteralRefusal> {
        match self {
            Self::Number(number) => Ok(number),
            _ => Err(LiteralRefusal::TypeMismatch),
        }
    }
}

/// Bytes as `m-wire` spells them: two lowercase hexadecimal digits each.
fn bytes(text: &str) -> Option<Vec<u8>> {
    text.len()
        .is_multiple_of(2)
        .then(|| {
            (0..text.len())
                .step_by(2)
                .map(|start| u8::from_str_radix(text.get(start..start + 2)?, 16).ok())
                .collect()
        })
        .flatten()
}

/// Bytes as `m-wire` spells them: two lowercase hexadecimal digits each.
pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut text, byte| {
            let _ = write!(text, "{byte:02x}");
            text
        })
}

#[cfg(feature = "serde")]
mod serde_impls {
    use std::fmt;

    use serde::de::{self, IgnoredAny, MapAccess, Visitor};
    use serde::ser;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    use super::{Literal, LiteralNumber, hex};
    use crate::value::Value;

    /// A managed value in its canonical Wire spelling: a number for the
    /// integer and float types, a float32 as its shortest binary32 round
    /// trip, and a string for every text-encoded type. A non-finite float
    /// has no spelling and refuses to serialize.
    impl Serialize for Value {
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            match self {
                Self::Null => serializer.serialize_unit(),
                Self::Boolean(value) => serializer.serialize_bool(*value),
                Self::Int32(value) => serializer.serialize_i32(*value),
                Self::Int64(value) => serializer.serialize_i64(*value),
                Self::Float32(value) if value.is_finite() => serializer.serialize_f32(*value),
                Self::Float64(value) if value.is_finite() => serializer.serialize_f64(*value),
                Self::Float32(_) | Self::Float64(_) => Err(ser::Error::custom(format_args!(
                    "{self:?} has no Wire spelling, which holds finite numbers alone"
                ))),
                Self::String(value) => serializer.serialize_str(value),
                Self::Numeric(value) => value.serialize(serializer),
                Self::Bytes(value) => serializer.serialize_str(&hex(value)),
                Self::Date(value) => value.serialize(serializer),
                Self::Time(value) => value.serialize(serializer),
                Self::Timestamp(value) => value.serialize(serializer),
                Self::Uuid(value) => value.serialize(serializer),
            }
        }
    }

    /// Reads a string, a number or a boolean, and refuses a null and every
    /// container. A number arrives as precisely as the deserializer holds it:
    /// as an integer, as the digits `serde_json` hands over under its
    /// `arbitrary_precision` feature and `parallax_yaml_json::from_value`
    /// hands over alike to a reader asking by `DIGITS`, or as a binary64
    /// alone.
    impl<'de> Deserialize<'de> for Literal {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            deserializer.deserialize_newtype_struct(DIGITS, LiteralVisitor)
        }
    }

    /// The newtype name `parallax_yaml_json::from_value` hands numbers over
    /// by their digits to, and every other value as it is.
    const DIGITS: &str = "$parallax::private::Digits";

    /// The key `serde_json` names a number by under `arbitrary_precision`: a
    /// mapping of this one key to the number's digits.
    const NUMBER_TOKEN: &str = "$serde_json::private::Number";

    struct LiteralVisitor;

    impl<'de> Visitor<'de> for LiteralVisitor {
        type Value = Literal;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("a non-null string, number or boolean literal")
        }

        fn visit_newtype_struct<D: Deserializer<'de>>(
            self,
            deserializer: D,
        ) -> Result<Literal, D::Error> {
            deserializer.deserialize_any(self)
        }

        fn visit_bool<E: de::Error>(self, value: bool) -> Result<Literal, E> {
            Ok(Literal::Boolean(value))
        }

        fn visit_i64<E: de::Error>(self, value: i64) -> Result<Literal, E> {
            Ok(Literal::Number(LiteralNumber::integer(value)))
        }

        fn visit_u64<E: de::Error>(self, value: u64) -> Result<Literal, E> {
            Ok(Literal::Number(LiteralNumber::whole(value)))
        }

        fn visit_i128<E: de::Error>(self, value: i128) -> Result<Literal, E> {
            Ok(Literal::Number(LiteralNumber::whole(value)))
        }

        fn visit_u128<E: de::Error>(self, value: u128) -> Result<Literal, E> {
            Ok(Literal::Number(LiteralNumber::whole(value)))
        }

        fn visit_f64<E: de::Error>(self, value: f64) -> Result<Literal, E> {
            Ok(Literal::Number(LiteralNumber::binary64(value)))
        }

        fn visit_str<E: de::Error>(self, value: &str) -> Result<Literal, E> {
            Ok(Literal::String(value.to_owned()))
        }

        fn visit_string<E: de::Error>(self, value: String) -> Result<Literal, E> {
            Ok(Literal::String(value))
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Literal, A::Error> {
            let refused = || de::Error::invalid_type(de::Unexpected::Map, &self);
            if map.next_key::<String>()?.as_deref() != Some(NUMBER_TOKEN) {
                return Err(refused());
            }
            let digits = map.next_value::<String>()?;
            match (LiteralNumber::digits(digits), map.next_key::<IgnoredAny>()?) {
                (Some(number), None) => Ok(Literal::Number(number)),
                _ => Err(refused()),
            }
        }
    }
}
