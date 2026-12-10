//! The Neutral Wire Codec: a serialized literal decoded by the Neutral Type a
//! member declares, and every managed value's one canonical spelling.

use std::fmt;

use crate::neutral_type::NeutralType;
use crate::value::Value;
use crate::value_types::{Date, Refusal, Time, Timestamp};

/// A document's serialized literal: a non-null string, number or boolean,
/// not yet typed by the member it is compared with.
#[derive(Debug, Clone, PartialEq)]
pub enum Literal {
    Boolean(bool),
    Integer(i64),
    /// A number with a fraction or an exponent, or an integer beyond `i64`.
    Float(f64),
    String(String),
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
    /// The managed value the literal denotes at a member declared
    /// `declared`.
    ///
    /// # Errors
    ///
    /// The [`LiteralRefusal`] that says why it denotes none.
    pub fn decode(self, declared: NeutralType) -> Result<Value, LiteralRefusal> {
        use LiteralRefusal::{OutOfSpace, TypeMismatch};
        let text = |parse: fn(&str) -> Option<Value>, literal: Self| match literal {
            Self::String(text) => parse(&text).ok_or(TypeMismatch),
            _ => Err(TypeMismatch),
        };
        match declared {
            NeutralType::Boolean => match self {
                Self::Boolean(boolean) => Ok(Value::Boolean(boolean)),
                _ => Err(TypeMismatch),
            },
            NeutralType::Int32 => self
                .integral()
                .and_then(|integer| i32::try_from(integer).map_err(|_| OutOfSpace))
                .map(Value::Int32),
            NeutralType::Int64 => self.integral().map(Value::Int64),
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_precision_loss,
                reason = "a number at a float32 names the binary32 nearest it"
            )]
            NeutralType::Float32 => match self {
                Self::Integer(integer) => Ok(integer as f32),
                Self::Float(float) => Some(float as f32)
                    .filter(|narrowed| narrowed.is_finite())
                    .ok_or(OutOfSpace),
                _ => Err(TypeMismatch),
            }
            .map(Value::Float32),
            #[expect(
                clippy::cast_precision_loss,
                reason = "a number at a float64 names the binary64 nearest it"
            )]
            NeutralType::Float64 => match self {
                Self::Integer(integer) => Ok(Value::Float64(integer as f64)),
                Self::Float(float) => Ok(Value::Float64(float)),
                _ => Err(TypeMismatch),
            },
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

    /// The integer a number with an exact integral value names.
    fn integral(self) -> Result<i64, LiteralRefusal> {
        match self {
            Self::Integer(integer) => Ok(integer),
            Self::Float(float) if float.is_finite() && float.fract() == 0.0 => {
                format!("{float:.0}")
                    .parse()
                    .map_err(|_| LiteralRefusal::OutOfSpace)
            }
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

#[cfg(feature = "serde")]
mod serde_impls {
    use std::fmt;
    use std::fmt::Write as _;

    use serde::de::{self, Visitor};
    use serde::ser;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    use super::Literal;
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

    /// Bytes as `m-wire` spells them: two lowercase hexadecimal digits each.
    fn hex(bytes: &[u8]) -> String {
        bytes
            .iter()
            .fold(String::with_capacity(bytes.len() * 2), |mut text, byte| {
                let _ = write!(text, "{byte:02x}");
                text
            })
    }

    /// Reads a string, a number or a boolean, and refuses a null and every
    /// container.
    impl<'de> Deserialize<'de> for Literal {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            deserializer.deserialize_any(LiteralVisitor)
        }
    }

    struct LiteralVisitor;

    impl Visitor<'_> for LiteralVisitor {
        type Value = Literal;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("a non-null string, number or boolean literal")
        }

        fn visit_bool<E: de::Error>(self, value: bool) -> Result<Literal, E> {
            Ok(Literal::Boolean(value))
        }

        fn visit_i64<E: de::Error>(self, value: i64) -> Result<Literal, E> {
            Ok(Literal::Integer(value))
        }

        #[expect(
            clippy::cast_precision_loss,
            reason = "an integer beyond i64 fits no integer member, and names the float nearest it"
        )]
        fn visit_u64<E: de::Error>(self, value: u64) -> Result<Literal, E> {
            Ok(i64::try_from(value).map_or(Literal::Float(value as f64), Literal::Integer))
        }

        #[expect(
            clippy::cast_precision_loss,
            reason = "an integer beyond i64 fits no integer member, and names the float nearest it"
        )]
        fn visit_i128<E: de::Error>(self, value: i128) -> Result<Literal, E> {
            Ok(i64::try_from(value).map_or(Literal::Float(value as f64), Literal::Integer))
        }

        #[expect(
            clippy::cast_precision_loss,
            reason = "an integer beyond i64 fits no integer member, and names the float nearest it"
        )]
        fn visit_u128<E: de::Error>(self, value: u128) -> Result<Literal, E> {
            Ok(i64::try_from(value).map_or(Literal::Float(value as f64), Literal::Integer))
        }

        fn visit_f64<E: de::Error>(self, value: f64) -> Result<Literal, E> {
            Ok(Literal::Float(value))
        }

        fn visit_str<E: de::Error>(self, value: &str) -> Result<Literal, E> {
            Ok(Literal::String(value.to_owned()))
        }

        fn visit_string<E: de::Error>(self, value: String) -> Result<Literal, E> {
            Ok(Literal::String(value))
        }
    }
}
