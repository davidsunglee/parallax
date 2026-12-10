use std::error::Error;
use std::fmt;

use serde::de::value::{BorrowedStrDeserializer, MapDeserializer, SeqDeserializer};
use serde::de::{
    self, Deserialize, DeserializeSeed, Deserializer, EnumAccess, IntoDeserializer, VariantAccess,
    Visitor,
};
use serde::forward_to_deserialize_any;

use crate::{Integer, JsonValue};

/// Reads a `T` out of `value`, as `T` reads it out of any serde format.
///
/// An enum reads from a string naming a unit variant, or from a mapping of
/// one entry whose key names the variant and whose value is its content, as
/// `serde_json` reads them.
///
/// # Errors
///
/// [`FromValueError`] when `value` is not a `T`, with `T`'s own message, or
/// holds an integer beyond 128 bits.
pub fn from_value<'de, T: Deserialize<'de>>(value: &'de JsonValue) -> Result<T, FromValueError> {
    T::deserialize(Tree(value))
}

/// Why a tree holds no value of the type read out of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FromValueError {
    message: String,
}

impl fmt::Display for FromValueError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl Error for FromValueError {}

impl de::Error for FromValueError {
    fn custom<T: fmt::Display>(message: T) -> Self {
        Self {
            message: message.to_string(),
        }
    }
}

#[derive(Clone, Copy)]
struct Tree<'de>(&'de JsonValue);

impl<'de> IntoDeserializer<'de, FromValueError> for Tree<'de> {
    type Deserializer = Self;

    fn into_deserializer(self) -> Self {
        self
    }
}

fn key(key: &str) -> BorrowedStrDeserializer<'_, FromValueError> {
    BorrowedStrDeserializer::new(key)
}

impl<'de> Deserializer<'de> for Tree<'de> {
    type Error = FromValueError;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, FromValueError> {
        match self.0 {
            JsonValue::Null => visitor.visit_unit(),
            JsonValue::Bool(value) => visitor.visit_bool(*value),
            JsonValue::Integer(value) => integer(value, visitor),
            JsonValue::Float(value) => visitor.visit_f64(*value),
            JsonValue::String(value) => visitor.visit_borrowed_str(value),
            JsonValue::Sequence(items) => {
                let mut items = SeqDeserializer::new(items.iter().map(Tree));
                let read = visitor.visit_seq(&mut items)?;
                items.end()?;
                Ok(read)
            }
            JsonValue::Mapping(mapping) => {
                let mut entries = MapDeserializer::new(
                    mapping.iter().map(|(name, value)| (Key(name), Tree(value))),
                );
                let read = visitor.visit_map(&mut entries)?;
                entries.end()?;
                Ok(read)
            }
        }
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, FromValueError> {
        match self.0 {
            JsonValue::Null => visitor.visit_none(),
            _ => visitor.visit_some(self),
        }
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        visitor: V,
    ) -> Result<V::Value, FromValueError> {
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _: &'static str,
        _: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, FromValueError> {
        match self.0 {
            JsonValue::String(variant) => visitor.visit_enum(key(variant)),
            JsonValue::Mapping(mapping) => match mapping.iter().collect::<Vec<_>>()[..] {
                [(variant, content)] => visitor.visit_enum(Variant { variant, content }),
                _ => Err(de::Error::custom(
                    "an enum's mapping holds one entry, naming its variant",
                )),
            },
            _ => Err(de::Error::custom(
                "an enum is a string or a mapping of one entry",
            )),
        }
    }

    forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string
        bytes byte_buf unit unit_struct seq tuple tuple_struct map struct
        identifier ignored_any
    }
}

/// A mapping's key, read as its string or as the number or boolean whose
/// text `to_value` writes for a key of that type.
#[derive(Clone, Copy)]
struct Key<'de>(&'de str);

impl<'de> IntoDeserializer<'de, FromValueError> for Key<'de> {
    type Deserializer = Self;

    fn into_deserializer(self) -> Self {
        self
    }
}

macro_rules! parsed_key {
    ($($deserialize:ident => $visit:ident),+ $(,)?) => {$(
        fn $deserialize<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, FromValueError> {
            match self.0.parse() {
                Ok(value) => visitor.$visit(value),
                Err(_) => visitor.visit_borrowed_str(self.0),
            }
        }
    )+};
}

impl<'de> Deserializer<'de> for Key<'de> {
    type Error = FromValueError;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, FromValueError> {
        visitor.visit_borrowed_str(self.0)
    }

    parsed_key! {
        deserialize_bool => visit_bool,
        deserialize_i8 => visit_i8,
        deserialize_i16 => visit_i16,
        deserialize_i32 => visit_i32,
        deserialize_i64 => visit_i64,
        deserialize_i128 => visit_i128,
        deserialize_u8 => visit_u8,
        deserialize_u16 => visit_u16,
        deserialize_u32 => visit_u32,
        deserialize_u64 => visit_u64,
        deserialize_u128 => visit_u128,
        deserialize_f32 => visit_f32,
        deserialize_f64 => visit_f64,
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        visitor: V,
    ) -> Result<V::Value, FromValueError> {
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _: &'static str,
        _: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, FromValueError> {
        visitor.visit_enum(key(self.0))
    }

    forward_to_deserialize_any! {
        char str string bytes byte_buf option unit unit_struct seq tuple tuple_struct
        map struct identifier ignored_any
    }
}

/// An integer as the narrowest of serde's integers that holds it.
fn integer<'de, V: Visitor<'de>>(value: &Integer, visitor: V) -> Result<V::Value, FromValueError> {
    if let Some(value) = value.as_i64() {
        return visitor.visit_i64(value);
    }
    let digits = value.to_string();
    if let Ok(value) = digits.parse::<u64>() {
        visitor.visit_u64(value)
    } else if let Ok(value) = digits.parse::<i128>() {
        visitor.visit_i128(value)
    } else if let Ok(value) = digits.parse::<u128>() {
        visitor.visit_u128(value)
    } else {
        Err(de::Error::custom(format_args!(
            "the integer {digits} is beyond 128 bits"
        )))
    }
}

/// A variant named by a mapping's one key, with the entry's value as its
/// content.
struct Variant<'de> {
    variant: &'de str,
    content: &'de JsonValue,
}

impl<'de> EnumAccess<'de> for Variant<'de> {
    type Error = FromValueError;
    type Variant = Tree<'de>;

    fn variant_seed<S: DeserializeSeed<'de>>(
        self,
        seed: S,
    ) -> Result<(S::Value, Tree<'de>), FromValueError> {
        seed.deserialize(key(self.variant))
            .map(|variant| (variant, Tree(self.content)))
    }
}

impl<'de> VariantAccess<'de> for Tree<'de> {
    type Error = FromValueError;

    fn unit_variant(self) -> Result<(), FromValueError> {
        Deserialize::deserialize(self)
    }

    fn newtype_variant_seed<S: DeserializeSeed<'de>>(
        self,
        seed: S,
    ) -> Result<S::Value, FromValueError> {
        seed.deserialize(self)
    }

    fn tuple_variant<V: Visitor<'de>>(
        self,
        _: usize,
        visitor: V,
    ) -> Result<V::Value, FromValueError> {
        self.deserialize_seq(visitor)
    }

    fn struct_variant<V: Visitor<'de>>(
        self,
        _: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, FromValueError> {
        self.deserialize_map(visitor)
    }
}
