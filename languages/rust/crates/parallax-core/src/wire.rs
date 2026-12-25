//! The Neutral Wire Codec: a serialized literal decoded by the Neutral Type a
//! field declares, and every managed value's one canonical spelling.

use std::borrow::Cow;
use std::fmt;
use std::fmt::Write as _;

use crate::value::{Date, Inadmissible, NeutralType, Refusal, Time, Timestamp, Uuid, Value};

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

/// A scalar as a query compares with it or a write states it, before the
/// field it is stated for judges it.
#[derive(Debug, Clone, PartialEq)]
pub enum ScalarInput {
    /// A value stated from Rust, by a Typed token or a Wire builder.
    Value(Value),
    /// A document's literal, as written.
    Literal(Literal),
}

impl ScalarInput {
    /// The value this input gives a field declared `declared`: a literal
    /// decoded by `declared` first, and either then admitted as a member of
    /// its value space, with a float's zero positive and a numeric at its
    /// declared scale.
    ///
    /// # Errors
    ///
    /// The [`LiteralRefusal`] that says why it gives none. Only a literal
    /// is refused as noncanonical, since a value holds no spelling.
    pub fn admitted_as(self, declared: NeutralType) -> Result<Value, LiteralRefusal> {
        let value = match self {
            Self::Value(value) => value,
            Self::Literal(literal) => literal.decode(declared)?,
        };
        value
            .admitted_as(declared)
            .map_err(|inadmissible| match inadmissible {
                Inadmissible::TypeMismatch => LiteralRefusal::TypeMismatch,
                Inadmissible::OutOfSpace => LiteralRefusal::OutOfSpace,
            })
    }
}

/// One field's value as a Wire write states it: a scalar, a list of values
/// for a collection, or a value object's fields by name. The field the
/// value is stated for judges it when the write is awaited.
#[derive(Debug, Clone, PartialEq)]
pub enum WireFieldInput {
    Scalar(ScalarInput),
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

impl From<ScalarInput> for WireFieldInput {
    fn from(input: ScalarInput) -> Self {
        Self::Scalar(input)
    }
}

impl From<Value> for WireFieldInput {
    fn from(value: Value) -> Self {
        Self::Scalar(ScalarInput::Value(value))
    }
}

macro_rules! wire_field_inputs_from {
    ($($from:ty),* $(,)?) => {
        $(
            impl From<$from> for WireFieldInput {
                fn from(value: $from) -> Self {
                    Self::Scalar(ScalarInput::Value(value.into()))
                }
            }
        )*
    };
}

wire_field_inputs_from! {
    bool, i32, i64, f32, f64, crate::value::Numeric, String, &str, &[u8],
    Date, Time, Timestamp, Uuid,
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
        value.map_or(Self::Scalar(ScalarInput::Value(Value::Null)), Into::into)
    }
}

/// Why a literal decodes to no value of a declared type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiteralRefusal {
    /// The literal's carrier or text cannot denote the declared type.
    TypeMismatch,
    /// The literal has the type's shape and denotes no value of it.
    OutOfSpace,
    /// The literal denotes a value of the type in a spelling other than the
    /// canonical one, which Wire admits no alternative to.
    Noncanonical,
}

impl LiteralRefusal {
    /// The code a serialized ingress reports the refusal under.
    #[must_use]
    pub fn code(self) -> &'static str {
        match self {
            Self::TypeMismatch => "neutral-literal-type-mismatch",
            Self::OutOfSpace => "neutral-literal-out-of-space",
            Self::Noncanonical => "neutral-literal-noncanonical",
        }
    }
}

impl fmt::Display for LiteralRefusal {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::TypeMismatch => "it cannot denote a value of the declared type",
            Self::OutOfSpace => "it denotes no value of the declared type",
            Self::Noncanonical => "it spells a value of the declared type noncanonically",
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
        match declared {
            NeutralType::Boolean => match self {
                Self::Boolean(boolean) => Ok(Value::Boolean(boolean)),
                _ => Err(LiteralRefusal::TypeMismatch),
            },
            NeutralType::Int32 => self.number()?.exact_integer().map(Value::Int32),
            NeutralType::Int64 => self.number()?.exact_integer().map(Value::Int64),
            NeutralType::Float32 => self.number()?.nearest_f32().map(Value::Float32),
            NeutralType::Float64 => self.number()?.nearest_f64().map(Value::Float64),
            NeutralType::String => self.text().map(Value::String),
            NeutralType::Numeric(parameters) => {
                number::fixed_point(&self.text()?, parameters).map(Value::Numeric)
            }
            NeutralType::Bytes => bytes(&self.text()?).map(Value::Bytes),
            NeutralType::Date => date(&self.text()?).map(Value::Date),
            NeutralType::Time => Time::parse(self.text()?.as_bytes())
                .map(Value::Time)
                .map_err(refused),
            NeutralType::Timestamp => timestamp(&self.text()?).map(Value::Timestamp),
            NeutralType::Uuid => uuid(&self.text()?).map(Value::Uuid),
        }
    }

    /// The count the literal denotes: an integral number that is not
    /// negative, however it is written; none for any other literal.
    #[must_use]
    pub fn count(self) -> Option<u64> {
        self.number().ok()?.exact_integer().ok()
    }

    fn number(self) -> Result<LiteralNumber, LiteralRefusal> {
        match self {
            Self::Number(number) => Ok(number),
            _ => Err(LiteralRefusal::TypeMismatch),
        }
    }

    fn text(self) -> Result<String, LiteralRefusal> {
        match self {
            Self::String(text) => Ok(text),
            _ => Err(LiteralRefusal::TypeMismatch),
        }
    }
}

/// The refusal of text a type's grammar rejects, or whose spelling names
/// no value, as `2026-02-30` does.
fn refused(refusal: Refusal) -> LiteralRefusal {
    match refusal {
        Refusal::Malformed => LiteralRefusal::TypeMismatch,
        Refusal::Impossible => LiteralRefusal::OutOfSpace,
    }
}

/// Bytes as `m-wire` spells them: two lowercase hexadecimal digits each.
/// Uppercase digits spell the same octets noncanonically.
fn bytes(text: &str) -> Result<Vec<u8>, LiteralRefusal> {
    let digits = text.as_bytes();
    if !digits.len().is_multiple_of(2) || !digits.iter().all(u8::is_ascii_hexdigit) {
        return Err(LiteralRefusal::TypeMismatch);
    }
    if digits.iter().any(u8::is_ascii_uppercase) {
        return Err(LiteralRefusal::Noncanonical);
    }
    let nibble = |digit: u8| match digit {
        b'0'..=b'9' => digit - b'0',
        _ => digit - b'a' + 10,
    };
    let (pairs, _) = digits.as_chunks::<2>();
    Ok(pairs
        .iter()
        .map(|&[high, low]| nibble(high) << 4 | nibble(low))
        .collect())
}

/// A date as `YYYY-MM-DD`. One written with fewer digits in a field, as
/// `2026-1-1`, spells it noncanonically.
fn date(text: &str) -> Result<Date, LiteralRefusal> {
    Date::parse(text.as_bytes()).map_err(|refusal| {
        let fields: Vec<&str> = text.split('-').collect();
        let loose = fields.len() == 3
            && fields.iter().zip([4, 2, 2]).all(|(field, width)| {
                (1..=width).contains(&field.len())
                    && field.bytes().all(|byte| byte.is_ascii_digit())
            });
        if refusal == Refusal::Impossible || !loose {
            return refused(refusal);
        }
        named_date(&fields).map_or(LiteralRefusal::OutOfSpace, |_| LiteralRefusal::Noncanonical)
    })
}

/// The date a year, a month and a day field name.
fn named_date(fields: &[&str]) -> Option<Date> {
    Date::from_ymd(
        fields[0].parse().ok()?,
        fields[1].parse().ok()?,
        fields[2].parse().ok()?,
    )
}

/// An instant as UTC text ending in `Z`. A numeric offset, `+00:00`
/// included, spells an instant noncanonically.
fn timestamp(text: &str) -> Result<Timestamp, LiteralRefusal> {
    const MICROSECONDS_PER_MINUTE: i64 = 60_000_000;
    let split = text
        .len()
        .checked_sub(6)
        .and_then(|at| text.split_at_checked(at));
    let Some((local, offset)) = split else {
        return Timestamp::parse(text.as_bytes()).map_err(refused);
    };
    let &[sign @ (b'+' | b'-'), h1, h2, b':', m1, m2] = offset.as_bytes() else {
        return Timestamp::parse(text.as_bytes()).map_err(refused);
    };
    let digits = [h1, h2, m1, m2];
    if !digits.iter().all(u8::is_ascii_digit) {
        return Err(LiteralRefusal::TypeMismatch);
    }
    let local = Timestamp::parse(format!("{local}Z").as_bytes()).map_err(refused)?;
    let [h1, h2, m1, m2] = digits.map(|digit| i64::from(digit - b'0'));
    let minutes = (h1 * 10 + h2) * 60 + m1 * 10 + m2;
    let east = if sign == b'-' { -minutes } else { minutes };
    let instant = (minutes < 24 * 60)
        .then(|| local.unix_microseconds() - east * MICROSECONDS_PER_MINUTE)
        .and_then(Timestamp::from_unix_microseconds);
    Err(instant.map_or(LiteralRefusal::OutOfSpace, |_| LiteralRefusal::Noncanonical))
}

/// A UUID as lowercase hyphenated text. Uppercase digits, or 32 digits
/// with no hyphen, spell one noncanonically.
fn uuid(text: &str) -> Result<Uuid, LiteralRefusal> {
    text.parse().map_err(|_| {
        let hyphenated = text.split('-').map(str::len).eq([8, 4, 4, 4, 12]);
        let bare = text.len() == 32 && !text.contains('-');
        let spelled = (hyphenated || bare)
            && text
                .bytes()
                .all(|byte| byte == b'-' || byte.is_ascii_hexdigit());
        if spelled {
            LiteralRefusal::Noncanonical
        } else {
            LiteralRefusal::TypeMismatch
        }
    })
}

impl Value {
    /// The canonical Wire text of a value its type spells as a JSON string,
    /// which stored documents and Wire results both write; none for a type
    /// spelled otherwise, and for no value.
    pub(crate) fn wire_text(&self) -> Option<Cow<'_, str>> {
        match self {
            Self::String(string) => Some(Cow::Borrowed(string)),
            Self::Numeric(numeric) => Some(Cow::Owned(numeric.to_string())),
            Self::Bytes(bytes) => Some(Cow::Owned(hex(bytes))),
            Self::Date(date) => Some(Cow::Owned(date.to_string())),
            Self::Time(time) => Some(Cow::Owned(time.to_string())),
            Self::Timestamp(timestamp) => Some(Cow::Owned(timestamp.to_string())),
            Self::Uuid(uuid) => Some(Cow::Owned(uuid.to_string())),
            Self::Null
            | Self::Boolean(_)
            | Self::Int32(_)
            | Self::Int64(_)
            | Self::Float32(_)
            | Self::Float64(_) => None,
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

#[cfg(feature = "serde")]
mod serde_impls {
    use std::collections::HashSet;
    use std::fmt;

    use serde::de::{self, IgnoredAny, MapAccess, SeqAccess, Visitor};
    use serde::ser;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    use super::number::{WrittenNumber, canonical_binary64};
    use super::{Literal, LiteralNumber, ScalarInput, WireFieldInput, WireInputs};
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
                Self::Float32(value) if value.is_finite() => {
                    serializer.serialize_f64(canonical_binary64(*value))
                }
                Self::Float64(value) if value.is_finite() => serializer.serialize_f64(*value),
                Self::Float32(_) | Self::Float64(_) => Err(ser::Error::custom(format_args!(
                    "{self:?} has no Wire spelling, which holds finite numbers alone"
                ))),
                Self::String(_)
                | Self::Numeric(_)
                | Self::Bytes(_)
                | Self::Date(_)
                | Self::Time(_)
                | Self::Timestamp(_)
                | Self::Uuid(_) => serializer.serialize_str(&self.wire_text().unwrap_or_default()),
            }
        }
    }

    /// A value in its canonical Wire spelling, and a literal as it was read.
    /// A number of more digits than a 64-bit integer or a binary64 spells
    /// refuses to serialize rather than round.
    impl Serialize for ScalarInput {
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            match self {
                Self::Value(value) => value.serialize(serializer),
                Self::Literal(Literal::Boolean(boolean)) => serializer.serialize_bool(*boolean),
                Self::Literal(Literal::String(text)) => serializer.serialize_str(text),
                Self::Literal(Literal::Number(number)) => match number.written() {
                    Some(WrittenNumber::Signed(integer)) => serializer.serialize_i64(integer),
                    Some(WrittenNumber::Unsigned(integer)) => serializer.serialize_u64(integer),
                    Some(WrittenNumber::Binary64(float)) => serializer.serialize_f64(float),
                    None => Err(ser::Error::custom(format_args!(
                        "{number:?} holds more digits than a serialized number keeps"
                    ))),
                },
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
            if map.next_key::<String>()?.as_deref() != Some(NUMBER_TOKEN) {
                return Err(de::Error::invalid_type(de::Unexpected::Map, &self));
            }
            digits(map, &self).map(Literal::Number)
        }
    }

    /// The number a mapping keyed by [`NUMBER_TOKEN`] hands over, once that
    /// key is read: its one value, which is JSON number text.
    fn digits<'de, A: MapAccess<'de>>(
        mut map: A,
        expected: &dyn de::Expected,
    ) -> Result<LiteralNumber, A::Error> {
        let digits = map.next_value::<String>()?;
        match (LiteralNumber::digits(digits), map.next_key::<IgnoredAny>()?) {
            (Some(number), None) => Ok(number),
            _ => Err(de::Error::invalid_type(de::Unexpected::Map, expected)),
        }
    }

    /// Reads a change document: an object naming each field once, with
    /// each field's input. Shape alone is read here; the write's entity
    /// judges each name and value when the write is awaited.
    impl<'de> Deserialize<'de> for WireInputs {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            deserializer.deserialize_map(InputsVisitor)
        }
    }

    /// Reads one field's input: a null as no value, a string, number or
    /// boolean as the literal written, which the field decodes, an array as
    /// a list and an object as a value object's fields. A number arrives as
    /// precisely as [`Literal`] reads one.
    impl<'de> Deserialize<'de> for WireFieldInput {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            deserializer.deserialize_newtype_struct(DIGITS, FieldInputVisitor)
        }
    }

    struct InputsVisitor;

    impl<'de> Visitor<'de> for InputsVisitor {
        type Value = WireInputs;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("an object of field names and their values")
        }

        fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<WireInputs, A::Error> {
            match fields(map)? {
                Fields::Stated(inputs) => Ok(inputs),
                Fields::Number(_) => Err(de::Error::invalid_type(
                    de::Unexpected::Other("a number"),
                    &self,
                )),
            }
        }
    }

    struct FieldInputVisitor;

    impl FieldInputVisitor {
        fn literal(literal: Literal) -> WireFieldInput {
            WireFieldInput::Scalar(ScalarInput::Literal(literal))
        }
    }

    impl<'de> Visitor<'de> for FieldInputVisitor {
        type Value = WireFieldInput;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("a null, a string, number or boolean, a list or an object")
        }

        fn visit_newtype_struct<D: Deserializer<'de>>(
            self,
            deserializer: D,
        ) -> Result<WireFieldInput, D::Error> {
            deserializer.deserialize_any(self)
        }

        fn visit_unit<E: de::Error>(self) -> Result<WireFieldInput, E> {
            Ok(WireFieldInput::Scalar(ScalarInput::Value(Value::Null)))
        }

        fn visit_bool<E: de::Error>(self, value: bool) -> Result<WireFieldInput, E> {
            LiteralVisitor.visit_bool(value).map(Self::literal)
        }

        fn visit_i64<E: de::Error>(self, value: i64) -> Result<WireFieldInput, E> {
            LiteralVisitor.visit_i64(value).map(Self::literal)
        }

        fn visit_u64<E: de::Error>(self, value: u64) -> Result<WireFieldInput, E> {
            LiteralVisitor.visit_u64(value).map(Self::literal)
        }

        fn visit_i128<E: de::Error>(self, value: i128) -> Result<WireFieldInput, E> {
            LiteralVisitor.visit_i128(value).map(Self::literal)
        }

        fn visit_u128<E: de::Error>(self, value: u128) -> Result<WireFieldInput, E> {
            LiteralVisitor.visit_u128(value).map(Self::literal)
        }

        fn visit_f64<E: de::Error>(self, value: f64) -> Result<WireFieldInput, E> {
            LiteralVisitor.visit_f64(value).map(Self::literal)
        }

        fn visit_str<E: de::Error>(self, value: &str) -> Result<WireFieldInput, E> {
            LiteralVisitor.visit_str(value).map(Self::literal)
        }

        fn visit_string<E: de::Error>(self, value: String) -> Result<WireFieldInput, E> {
            LiteralVisitor.visit_string(value).map(Self::literal)
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut items: A) -> Result<WireFieldInput, A::Error> {
            let mut list = Vec::with_capacity(items.size_hint().unwrap_or(0));
            while let Some(item) = items.next_element::<WireFieldInput>()? {
                list.push(item);
            }
            Ok(WireFieldInput::List(list))
        }

        fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<WireFieldInput, A::Error> {
            Ok(match fields(map)? {
                Fields::Stated(inputs) => WireFieldInput::ValueObject(inputs),
                Fields::Number(number) => Self::literal(Literal::Number(number)),
            })
        }
    }

    /// What an object states: fields by name, or, where its one key is
    /// [`NUMBER_TOKEN`] and that key's value a string, a number by its
    /// digits.
    enum Fields {
        Stated(WireInputs),
        Number(LiteralNumber),
    }

    /// What `map` states, its fields in its order, refusing a name it
    /// repeats and a number whose digits are not JSON number text.
    fn fields<'de, A: MapAccess<'de>>(mut map: A) -> Result<Fields, A::Error> {
        let mut fields = Vec::with_capacity(map.size_hint().unwrap_or(0));
        while let Some(name) = map.next_key::<String>()? {
            fields.push((name, map.next_value::<WireFieldInput>()?));
        }
        let mut seen = HashSet::with_capacity(fields.len());
        if let Some((name, _)) = fields.iter().find(|(name, _)| !seen.insert(name.as_str())) {
            return Err(de::Error::custom(format_args!(
                "the field `{name}` is stated twice in one object"
            )));
        }
        match fields.as_mut_slice() {
            [(name, WireFieldInput::Scalar(ScalarInput::Literal(Literal::String(digits))))]
                if name == NUMBER_TOKEN =>
            {
                LiteralNumber::digits(std::mem::take(digits))
                    .map(Fields::Number)
                    .ok_or_else(|| de::Error::invalid_type(de::Unexpected::Map, &FieldInputVisitor))
            }
            _ => Ok(Fields::Stated(WireInputs(fields))),
        }
    }
}
