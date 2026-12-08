use std::borrow::Cow;

use parallax_core::{
    AttributeDeclaration, KeySequence, Multiplicity, NeutralType, PrimaryKeyGeneration,
};

/// Closes every trait of this module to the types implemented here: each
/// states a fact core checks, which a downstream implementation could
/// misstate.
mod sealed {
    pub trait Sealed {}
}

/// A type a field of an entity may have, and the member it declares.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a field type Parallax supports",
    label = "unsupported field type",
    note = "the supported field types are the implementors of `parallax::FieldType`"
)]
pub trait FieldType: sealed::Sealed {
    #[doc(hidden)]
    const SCALAR: Scalar;
}

/// The attribute a field type declares: its kind of value, whether it may be
/// null, and whether it holds one value or a collection.
#[doc(hidden)]
#[derive(Debug, Clone, Copy)]
pub struct Scalar {
    kind: Kind,
    nullable: bool,
    multiplicity: Multiplicity,
}

#[derive(Debug, Clone, Copy)]
enum Kind {
    /// A type whose Neutral Type the field type alone fixes.
    Fixed(NeutralType),
    /// A numeric type, whose precision and scale the field declares.
    #[cfg_attr(
        not(feature = "rust_decimal"),
        expect(dead_code, reason = "every numeric field type is behind a feature")
    )]
    Numeric,
}

impl Scalar {
    const fn one(kind: Kind) -> Self {
        Self {
            kind,
            nullable: false,
            multiplicity: Multiplicity::One,
        }
    }

    const fn nullable(kind: Kind) -> Self {
        Self {
            nullable: true,
            ..Self::one(kind)
        }
    }

    const fn many(kind: Kind) -> Self {
        Self {
            multiplicity: Multiplicity::Many,
            ..Self::one(kind)
        }
    }
}

/// Each type, `Option` of it for a nullable attribute, and `Vec` of it for
/// a collection of its values.
macro_rules! field_types {
    ($($field_type:ty => $kind:expr),* $(,)?) => {
        $(
            impl sealed::Sealed for $field_type {}
            impl sealed::Sealed for Option<$field_type> {}
            impl sealed::Sealed for Vec<$field_type> {}

            impl FieldType for $field_type {
                const SCALAR: Scalar = Scalar::one($kind);
            }

            impl FieldType for Option<$field_type> {
                const SCALAR: Scalar = Scalar::nullable($kind);
            }

            impl FieldType for Vec<$field_type> {
                const SCALAR: Scalar = Scalar::many($kind);
            }
        )*
    };
}

field_types! {
    bool => Kind::Fixed(NeutralType::Boolean),
    i32 => Kind::Fixed(NeutralType::Int32),
    i64 => Kind::Fixed(NeutralType::Int64),
    f32 => Kind::Fixed(NeutralType::Float32),
    f64 => Kind::Fixed(NeutralType::Float64),
    String => Kind::Fixed(NeutralType::String),
    // Bytes, which no list of `u8` stands for: core has no 8-bit integer.
    Vec<u8> => Kind::Fixed(NeutralType::Bytes),
}

#[cfg(feature = "jiff")]
field_types! {
    jiff::Timestamp => Kind::Fixed(NeutralType::Timestamp),
    jiff::civil::Date => Kind::Fixed(NeutralType::Date),
    jiff::civil::Time => Kind::Fixed(NeutralType::Time),
}

#[cfg(feature = "uuid")]
field_types! {
    uuid::Uuid => Kind::Fixed(NeutralType::Uuid),
}

/// A numeric field type, and the most digits its values hold.
#[diagnostic::on_unimplemented(
    message = "`numeric(precision, scale)` declares a numeric field, and `{Self}` is not one",
    label = "not a numeric field"
)]
pub trait NumericFieldType: FieldType {
    const MAX_PRECISION: u32;
}

#[cfg(feature = "rust_decimal")]
macro_rules! numeric_field_types {
    ($($field_type:ty => $max_precision:expr),* $(,)?) => {
        $(
            field_types! { $field_type => Kind::Numeric }

            impl NumericFieldType for $field_type {
                const MAX_PRECISION: u32 = $max_precision;
            }

            impl NumericFieldType for Option<$field_type> {
                const MAX_PRECISION: u32 = $max_precision;
            }

            impl NumericFieldType for Vec<$field_type> {
                const MAX_PRECISION: u32 = $max_precision;
            }
        )*
    };
}

#[cfg(feature = "rust_decimal")]
numeric_field_types! {
    rust_decimal::Decimal => 28,
}

/// A field type whose values `max_length` can bound.
#[diagnostic::on_unimplemented(
    message = "`max_length` bounds a string field, and `{Self}` is not one",
    label = "not a string field"
)]
pub trait LengthBounded: FieldType {}

impl LengthBounded for String {}
impl LengthBounded for Option<String> {}

/// A field type a primary key may have.
#[diagnostic::on_unimplemented(
    message = "a primary key is `i32`, `i64`, `String` or `uuid::Uuid`, and `{Self}` is none of them",
    label = "not a primary-key type"
)]
pub trait KeyFieldType: FieldType {}

/// A field type whose keys a key sequence can allocate.
#[diagnostic::on_unimplemented(
    message = "a key sequence allocates `i32` or `i64` keys, and `{Self}` is neither",
    label = "not a key-sequence type"
)]
pub trait SequenceKeyFieldType: KeyFieldType {}

macro_rules! key_field_types {
    ($($field_type:ty),* $(,)?) => {
        $(
            impl KeyFieldType for $field_type {}
            impl KeyFieldType for Option<$field_type> {}
        )*
    };
}

key_field_types!(i32, i64, String);

#[cfg(feature = "uuid")]
key_field_types!(uuid::Uuid);

impl SequenceKeyFieldType for i32 {}
impl SequenceKeyFieldType for Option<i32> {}
impl SequenceKeyFieldType for i64 {}
impl SequenceKeyFieldType for Option<i64> {}

/// The width an explicit version may declare.
#[diagnostic::on_unimplemented(
    message = "a version is `i32` or `i64`, and `{Self}` is neither",
    label = "not a version width"
)]
pub trait VersionWidth: sealed::Sealed {
    const NEUTRAL_TYPE: NeutralType;
}

impl VersionWidth for i32 {
    const NEUTRAL_TYPE: NeutralType = NeutralType::Int32;
}

impl VersionWidth for i64 {
    const NEUTRAL_TYPE: NeutralType = NeutralType::Int64;
}

/// The facts of an attribute a field's type and its `numeric(..)` declare.
#[doc(hidden)]
#[derive(Debug, Clone, Copy)]
pub struct ScalarAttribute {
    neutral_type: NeutralType,
    nullable: bool,
    multiplicity: Multiplicity,
}

impl Scalar {
    const fn attribute(self, neutral_type: NeutralType) -> ScalarAttribute {
        ScalarAttribute {
            neutral_type,
            nullable: self.nullable,
            multiplicity: self.multiplicity,
        }
    }
}

/// The scalar attribute a field of type `T` declares on its own.
///
/// # Panics
///
/// When `T` is numeric, whose field declares its `numeric(precision, scale)`.
/// The derive evaluates the call in a constant, so the panic is a compile error.
#[must_use]
#[expect(
    clippy::panic,
    reason = "evaluated only in a constant, where the panic is the compile error"
)]
pub const fn scalar<T: FieldType>() -> ScalarAttribute {
    match T::SCALAR.kind {
        Kind::Fixed(neutral_type) => T::SCALAR.attribute(neutral_type),
        Kind::Numeric => panic!("a numeric field declares its `numeric(precision, scale)`"),
    }
}

/// The scalar attribute of `Numeric(precision, scale)` a field of type `T`
/// declares.
///
/// # Panics
///
/// When the declaration breaks core's bounds or needs more digits than `T`
/// holds. The derive evaluates the call in a constant, so the panic is a
/// compile error.
#[must_use]
#[expect(
    clippy::panic,
    reason = "evaluated only in a constant, where the panic is the compile error"
)]
pub const fn numeric<T: NumericFieldType>(precision: u32, scale: u32) -> ScalarAttribute {
    assert!(
        precision <= T::MAX_PRECISION,
        "this `numeric(precision, scale)` needs more digits than the field's type holds"
    );
    match NeutralType::numeric(precision, scale) {
        Some(numeric) => T::SCALAR.attribute(numeric),
        None => panic!(
            "`numeric(precision, scale)` needs a precision of at least 1 and a scale of at most the precision"
        ),
    }
}

/// The attribute a field declares, stored in `column` or its default.
#[must_use]
pub fn attribute(
    name: &'static str,
    column: Option<&'static str>,
    scalar: ScalarAttribute,
) -> AttributeDeclaration {
    AttributeDeclaration::new(name, scalar.neutral_type, column.map(Cow::Borrowed))
        .nullable(scalar.nullable)
        .multiplicity(scalar.multiplicity)
}

/// `primary_key` on a field of type `T`, allocated as `generation` says.
#[must_use]
pub const fn key<T: KeyFieldType>(
    generation: PrimaryKeyGeneration,
) -> Option<PrimaryKeyGeneration> {
    Some(generation)
}

/// `key_sequence(..)` on a key field of type `T`.
#[must_use]
pub const fn key_sequence<T: SequenceKeyFieldType>(sequence: KeySequence) -> PrimaryKeyGeneration {
    PrimaryKeyGeneration::KeySequence(sequence)
}

/// `max_length = count` on a field of type `T`.
#[must_use]
pub const fn max_length<T: LengthBounded>(count: u32) -> Option<u32> {
    Some(count)
}

/// The explicit version `optimistic_locking(name: T)` declares, stored in
/// `column` or its default.
#[must_use]
pub fn version<T: VersionWidth>(
    name: &'static str,
    column: Option<&'static str>,
) -> AttributeDeclaration {
    AttributeDeclaration::new(name, T::NEUTRAL_TYPE, column.map(Cow::Borrowed))
        .optimistic_locking(true)
}

#[cfg(test)]
mod tests;
