use std::any::TypeId;
use std::borrow::Cow;

use parallax_core::{
    AttributeDeclaration, EntityDeclaration, KeySequence, Multiplicity,
    NestedValueObjectOccurrence, NeutralType, PrimaryKeyGeneration, Value,
    ValueObjectAttributeDeclaration, ValueObjectDeclaration, ValueObjectOccurrence,
    ValueObjectSource,
};

use crate::value_object::ValueObject;

/// Closes every trait of this module to the types implemented here: each
/// states a fact core checks, which a downstream implementation could
/// misstate.
mod sealed {
    pub trait Sealed {}
}

/// A type a field of an entity or a value object may have, and the member
/// it declares: a scalar attribute, or a value object occurrence when the
/// type is a [`ValueObject`], `Option` of one, or `Vec` of one.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a field type Parallax supports",
    label = "unsupported field type",
    note = "the supported field types are the implementors of `parallax::FieldType`"
)]
pub trait FieldType: sealed::Sealed + Sized {
    #[doc(hidden)]
    const MEMBER: Member;

    /// How a value of the type crosses the port, for a type a read carries.
    #[doc(hidden)]
    const CODEC: Option<Codec<Self>> = None;
}

/// How values of a field type become managed values and back.
#[doc(hidden)]
pub struct Codec<T> {
    decode: fn(Value) -> Option<T>,
    encode: fn(&T) -> Value,
}

impl<T> Codec<T> {
    /// The field value `value` holds, if it holds one of the type.
    pub(crate) fn decode(&self, value: Value) -> Option<T> {
        (self.decode)(value)
    }

    pub(crate) fn encode(&self, field: &T) -> Value {
        (self.encode)(field)
    }
}

/// A non-null scalar field type whose values a read carries.
#[doc(hidden)]
pub trait CarriedScalar: ScalarFieldType + Clone + Into<Value> {
    fn carried(value: Value) -> Option<Self>;
}

/// A field type an equality compares, and the non-null value it compares
/// with: the type itself, or the type its `Option` holds.
#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a field type an equality compares",
    label = "not comparable"
)]
pub trait Comparable: ScalarFieldType {
    type Operand: CarriedScalar;
}

macro_rules! carried_scalars {
    ($($field_type:ty => $variant:ident),* $(,)?) => {
        $(
            impl CarriedScalar for $field_type {
                fn carried(value: Value) -> Option<Self> {
                    match value {
                        Value::$variant(field) => Some(field),
                        _ => None,
                    }
                }
            }

            impl Comparable for $field_type {
                type Operand = $field_type;
            }

            impl Comparable for Option<$field_type> {
                type Operand = $field_type;
            }
        )*
    };
}

carried_scalars! {
    bool => Boolean,
    i32 => Int32,
    i64 => Int64,
    f32 => Float32,
    f64 => Float64,
    String => String,
}

fn encode_one<T: CarriedScalar>(field: &T) -> Value {
    field.clone().into()
}

#[expect(
    clippy::option_option,
    reason = "the outer option says whether the value is of the type, the inner is the field"
)]
fn decode_optional<T: CarriedScalar>(value: Value) -> Option<Option<T>> {
    match value {
        Value::Null => Some(None),
        value => T::carried(value).map(Some),
    }
}

#[expect(
    clippy::ref_option,
    reason = "a codec encodes every field type through a reference to the field"
)]
fn encode_optional<T: CarriedScalar>(field: &Option<T>) -> Value {
    field.clone().map_or(Value::Null, Into::into)
}

const fn one<T: CarriedScalar>() -> Codec<T> {
    Codec {
        decode: T::carried,
        encode: encode_one::<T>,
    }
}

const fn optional<T: CarriedScalar>() -> Codec<Option<T>> {
    Codec {
        decode: decode_optional::<T>,
        encode: encode_optional::<T>,
    }
}

/// A field type that declares a scalar attribute.
#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "this field key declares a scalar attribute, and `{Self}` is not a scalar field type",
    label = "not a scalar field"
)]
pub trait ScalarFieldType: FieldType {
    const SCALAR: Scalar;
}

/// The member a field type declares.
#[doc(hidden)]
#[derive(Debug, Clone, Copy)]
pub enum Member {
    Scalar(Scalar),
    ValueObject(Occurrence),
}

/// The occurrence a value object field type declares: whether it may be
/// null, whether it holds one value object or a collection, and the type
/// that declares its shape.
#[doc(hidden)]
#[derive(Debug, Clone, Copy)]
pub struct Occurrence {
    nullable: bool,
    multiplicity: Multiplicity,
    source: fn() -> ValueObjectSource,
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
    ($($field_type:ty => $kind:expr $(=> $one:ident $optional:ident)?),* $(,)?) => {
        $(
            impl sealed::Sealed for $field_type {}
            impl sealed::Sealed for Option<$field_type> {}
            impl sealed::Sealed for Vec<$field_type> {}

            impl ScalarFieldType for $field_type {
                const SCALAR: Scalar = Scalar::one($kind);
            }

            impl ScalarFieldType for Option<$field_type> {
                const SCALAR: Scalar = Scalar::nullable($kind);
            }

            impl ScalarFieldType for Vec<$field_type> {
                const SCALAR: Scalar = Scalar::many($kind);
            }

            impl FieldType for $field_type {
                const MEMBER: Member = Member::Scalar(<Self as ScalarFieldType>::SCALAR);
                $(const CODEC: Option<Codec<Self>> = Some($one::<$field_type>());)?
            }

            impl FieldType for Option<$field_type> {
                const MEMBER: Member = Member::Scalar(<Self as ScalarFieldType>::SCALAR);
                $(const CODEC: Option<Codec<Self>> = Some($optional::<$field_type>());)?
            }

            impl FieldType for Vec<$field_type> {
                const MEMBER: Member = Member::Scalar(<Self as ScalarFieldType>::SCALAR);
            }
        )*
    };
}

field_types! {
    bool => Kind::Fixed(NeutralType::Boolean) => one optional,
    i32 => Kind::Fixed(NeutralType::Int32) => one optional,
    i64 => Kind::Fixed(NeutralType::Int64) => one optional,
    f32 => Kind::Fixed(NeutralType::Float32) => one optional,
    f64 => Kind::Fixed(NeutralType::Float64) => one optional,
    String => Kind::Fixed(NeutralType::String) => one optional,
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

impl<T: ValueObject> sealed::Sealed for T {}
impl<T: ValueObject> sealed::Sealed for Option<T> {}
impl<T: ValueObject> sealed::Sealed for Vec<T> {}

/// The shape of a value object type `T`, which resolution declares once
/// however many occurrences name it.
fn source<T: ValueObject>() -> ValueObjectSource {
    ValueObjectSource::Type {
        key: TypeId::of::<T>(),
        declare: T::declaration,
    }
}

const fn occurrence<T: ValueObject>(nullable: bool, multiplicity: Multiplicity) -> Member {
    Member::ValueObject(Occurrence {
        nullable,
        multiplicity,
        source: source::<T>,
    })
}

impl<T: ValueObject> FieldType for T {
    const MEMBER: Member = occurrence::<T>(false, Multiplicity::One);
}

impl<T: ValueObject> FieldType for Option<T> {
    const MEMBER: Member = occurrence::<T>(true, Multiplicity::One);
}

impl<T: ValueObject> FieldType for Vec<T> {
    const MEMBER: Member = occurrence::<T>(false, Multiplicity::Many);
}

/// A numeric field type, and the most digits its values hold.
#[diagnostic::on_unimplemented(
    message = "`numeric(precision, scale)` declares a numeric field, and `{Self}` is not one",
    label = "not a numeric field"
)]
pub trait NumericFieldType: ScalarFieldType {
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
pub trait LengthBounded: ScalarFieldType {}

impl LengthBounded for String {}
impl LengthBounded for Option<String> {}

/// A field type a primary key may have.
#[diagnostic::on_unimplemented(
    message = "a primary key is `i32`, `i64`, `String` or `uuid::Uuid`, and `{Self}` is none of them",
    label = "not a primary-key type"
)]
pub trait KeyFieldType: ScalarFieldType {}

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

/// What a field declares, from its type and its `numeric(..)`.
#[doc(hidden)]
#[derive(Debug, Clone, Copy)]
pub enum Declared {
    Attribute(ScalarAttribute),
    ValueObject(Occurrence),
}

/// The member a field of type `T` declares on its own.
///
/// # Panics
///
/// When `T` is numeric, whose field declares its `numeric(precision, scale)`.
/// The derive evaluates the call in a constant, so the panic is a compile error.
#[must_use]
pub const fn declared<T: FieldType>() -> Declared {
    match T::MEMBER {
        Member::Scalar(scalar) => Declared::Attribute(fixed(scalar)),
        Member::ValueObject(occurrence) => Declared::ValueObject(occurrence),
    }
}

/// The scalar attribute a field of type `T` declares on its own.
///
/// # Panics
///
/// As [`declared`] does.
#[must_use]
pub const fn scalar<T: ScalarFieldType>() -> ScalarAttribute {
    fixed(T::SCALAR)
}

#[expect(
    clippy::panic,
    reason = "evaluated only in a constant, where the panic is the compile error"
)]
const fn fixed(scalar: Scalar) -> ScalarAttribute {
    match scalar.kind {
        Kind::Fixed(neutral_type) => scalar.attribute(neutral_type),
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

/// A member of an entity, as its field declares it.
#[doc(hidden)]
#[derive(Debug)]
pub enum DeclaredMember {
    Attribute(AttributeDeclaration),
    ValueObject(ValueObjectOccurrence),
}

/// The member a field declares, whose declared column is `column` or else
/// its default.
#[must_use]
pub fn member(
    name: &'static str,
    column: Option<&'static str>,
    declared: Declared,
) -> DeclaredMember {
    match declared {
        Declared::Attribute(scalar) => DeclaredMember::Attribute(attribute(name, column, scalar)),
        Declared::ValueObject(occurrence) => {
            DeclaredMember::ValueObject(ValueObjectOccurrence::new(
                name,
                column.map(Cow::Borrowed),
                occurrence.multiplicity,
                occurrence.nullable,
                (occurrence.source)(),
            ))
        }
    }
}

/// A member of a value object, as its field declares it.
#[doc(hidden)]
#[derive(Debug)]
pub enum ValueObjectMember {
    Attribute(ValueObjectAttributeDeclaration),
    Nested(NestedValueObjectOccurrence),
}

/// The member a value object's field declares.
#[must_use]
pub fn value_object_member(name: &'static str, declared: Declared) -> ValueObjectMember {
    match declared {
        Declared::Attribute(scalar) => {
            ValueObjectMember::Attribute(ValueObjectAttributeDeclaration::new(
                name,
                scalar.neutral_type,
                scalar.nullable,
                scalar.multiplicity,
            ))
        }
        Declared::ValueObject(occurrence) => {
            ValueObjectMember::Nested(NestedValueObjectOccurrence::new(
                name,
                occurrence.multiplicity,
                occurrence.nullable,
                (occurrence.source)(),
            ))
        }
    }
}

/// A value object's declaration from its fields' members, each kind in field
/// order.
#[must_use]
pub fn value_object(
    members: impl IntoIterator<Item = ValueObjectMember>,
) -> ValueObjectDeclaration {
    let (attributes, nested) = members.into_iter().fold(
        (Vec::new(), Vec::new()),
        |(mut attributes, mut nested), member| {
            match member {
                ValueObjectMember::Attribute(attribute) => attributes.push(attribute),
                ValueObjectMember::Nested(occurrence) => nested.push(occurrence),
            }
            (attributes, nested)
        },
    );
    ValueObjectDeclaration::new(attributes, nested)
}

/// The entity declaration with its fields' members, each kind in field
/// order.
#[must_use]
pub fn with_members(
    declaration: EntityDeclaration,
    members: impl IntoIterator<Item = DeclaredMember>,
) -> EntityDeclaration {
    let (attributes, value_objects) = members.into_iter().fold(
        (Vec::new(), Vec::new()),
        |(mut attributes, mut value_objects), member| {
            match member {
                DeclaredMember::Attribute(attribute) => attributes.push(attribute),
                DeclaredMember::ValueObject(occurrence) => value_objects.push(occurrence),
            }
            (attributes, value_objects)
        },
    );
    declaration
        .attributes(attributes)
        .value_objects(value_objects)
}

/// `read_only` on a field of type `T`.
#[must_use]
pub const fn read_only<T: ScalarFieldType>() -> bool {
    true
}

/// The attribute a field declares, whose declared column is `column` or else
/// its default.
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

/// The explicit version `optimistic_locking(name: T)` declares, whose
/// declared column is `column` or else its default.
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
