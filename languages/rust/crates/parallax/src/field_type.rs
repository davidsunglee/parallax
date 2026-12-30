use std::any::TypeId;
use std::borrow::Cow;
use std::sync::{Arc, OnceLock};

use parallax_core::{
    AttributeDeclaration, ConversionError, Date, DocumentValue, EntityDeclaration, FieldValue,
    KeySequence, Multiplicity, NestedValueObjectOccurrence, NeutralType, Numeric,
    PrimaryKeyGeneration, Time, Timestamp, Uuid, Value, ValueObjectAttributeDeclaration,
    ValueObjectDeclaration, ValueObjectOccurrence, ValueObjectSource,
};

use crate::entity::{BoundScope, Collection, Field, NestedField, NestedTokens, Unnested};
use crate::value_object::{DocumentReader, DocumentWriter, ValueObject};

/// Closes every trait of this module to the types implemented here: each
/// states a fact core checks, which a downstream implementation could
/// misstate.
mod sealed {
    pub trait Sealed {}
}

/// A type a field of an entity or a value object may have, and what it
/// declares: a scalar attribute, or a value object occurrence when the
/// type is a [`ValueObject`], `Option` of one, or `Vec` of one.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a field type Parallax supports",
    label = "unsupported field type",
    note = "the supported field types are the implementors of `parallax::FieldType`"
)]
pub trait FieldType: sealed::Sealed + Sized {
    #[doc(hidden)]
    const KIND: FieldKind;

    /// How a value of the type crosses the port.
    #[doc(hidden)]
    const CODEC: Codec<Self>;

    /// The tokens a field token of the type reaches past its field.
    #[doc(hidden)]
    type Nested<S>: NestedTokens;
}

/// How values of a field type become managed values and back.
#[doc(hidden)]
pub struct Codec<T> {
    decode: fn(FieldValue) -> Result<T, Option<ConversionError>>,
    encode: fn(&T) -> Result<FieldValue, ConversionError>,
}

impl<T> Codec<T> {
    /// The field value `value` holds: `Err(None)` for a value of another
    /// type or form, and the conversion's failure for one the field's type
    /// cannot hold.
    pub(crate) fn decode(&self, value: FieldValue) -> Result<T, Option<ConversionError>> {
        (self.decode)(value)
    }

    /// The managed value of `field`, or why Parallax cannot store it.
    pub(crate) fn encode(&self, field: &T) -> Result<FieldValue, ConversionError> {
        (self.encode)(field)
    }
}

impl<T: ScalarFieldType> Codec<T> {
    /// The field value the scalar `value` holds, as [`decode`](Self::decode)
    /// answers.
    pub(crate) fn decode_scalar(&self, value: Value) -> Result<T, Option<ConversionError>> {
        self.decode(FieldValue::Scalar(value))
    }

    /// The managed scalar of a single scalar `field`, or why Parallax
    /// cannot store it.
    pub(crate) fn encode_scalar(&self, field: &T) -> Result<Value, ConversionError> {
        #[expect(clippy::expect_used, reason = "a single scalar field encodes a scalar")]
        self.encode(field)
            .map(|value| value.scalar().cloned().expect("a scalar field's value"))
    }
}

/// A non-null scalar field type whose values a read carries.
#[doc(hidden)]
pub trait CarriedScalar: ScalarFieldType + Clone {
    /// The field value `value` holds: `Err(None)` for a value of another
    /// type, and the conversion's failure for one the type cannot hold.
    fn carried(value: Value) -> Result<Self, Option<ConversionError>>;

    /// The managed value of the field, or why Parallax cannot store it.
    fn managed(&self) -> Result<Value, ConversionError>;
}

/// A field type a comparison, range, membership or Sort Key reads, and the
/// non-null value it compares with: the type itself, or the type its
/// `Option` holds.
#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a field type a comparison or ordering reads",
    label = "not comparable",
    note = "a scalar collection is compared through a quantifier, not directly"
)]
pub trait Comparable: ScalarFieldType {
    type Operand: CarriedScalar;
}

/// A field type a string operator matches: `String`, or `Option<String>`.
#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a string field type",
    label = "not a string",
    note = "a string operator matches the text of a `String` or `Option<String>` field"
)]
pub trait Textual: Comparable {}

impl Textual for String {}
impl Textual for Option<String> {}

/// A field type whose value may be null: `Option` of a scalar type.
#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "`{Self}` is never null",
    label = "not optional",
    note = "a null check reads an optional field, whose type is `Option<..>`"
)]
pub trait Nullable: Comparable {}

impl<T> Nullable for Option<T> where Self: Comparable {}

/// Each type that `Value` carries as it is, with the variant carrying it.
macro_rules! carried_scalars {
    ($($field_type:ty => $variant:ident),* $(,)?) => {
        $(
            impl CarriedScalar for $field_type {
                fn carried(value: Value) -> Result<Self, Option<ConversionError>> {
                    match value {
                        Value::$variant(field) => Ok(field),
                        _ => Err(None),
                    }
                }

                fn managed(&self) -> Result<Value, ConversionError> {
                    Ok(Value::$variant(self.clone()))
                }
            }
        )*
        comparable!($($field_type),*);
    };
}

macro_rules! comparable {
    ($($field_type:ty),* $(,)?) => {
        $(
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
    Vec<u8> => Bytes,
    Numeric => Numeric,
    Date => Date,
    Time => Time,
    Timestamp => Timestamp,
    Uuid => Uuid,
}

/// A conversion that always succeeds, or one that can fail.
#[cfg(any(feature = "jiff", feature = "uuid", feature = "rust_decimal"))]
macro_rules! convert {
    (into, $value:expr) => {
        Ok($value.into())
    };
    (try_into, $value:expr) => {
        $value.try_into()
    };
}

/// Each community type, which `Value` carries as the Parallax value type it
/// converts through, from it and into it.
#[cfg(any(feature = "jiff", feature = "uuid", feature = "rust_decimal"))]
macro_rules! converted_scalars {
    ($($field_type:ty => $variant:ident, $from:ident, $into:ident);* $(;)?) => {
        $(
            impl CarriedScalar for $field_type {
                fn carried(value: Value) -> Result<Self, Option<ConversionError>> {
                    match value {
                        Value::$variant(field) => convert!($from, field).map_err(Some),
                        _ => Err(None),
                    }
                }

                fn managed(&self) -> Result<Value, ConversionError> {
                    convert!($into, *self).map(Value::$variant)
                }
            }
        )*
        comparable!($($field_type),*);
    };
}

#[cfg(feature = "jiff")]
converted_scalars! {
    jiff::Timestamp => Timestamp, try_into, try_into;
    jiff::civil::Date => Date, into, try_into;
    jiff::civil::Time => Time, into, try_into;
}

#[cfg(feature = "uuid")]
converted_scalars! {
    uuid::Uuid => Uuid, into, into;
}

#[cfg(feature = "rust_decimal")]
converted_scalars! {
    rust_decimal::Decimal => Numeric, try_into, into;
}

fn decode_one<T: CarriedScalar>(value: FieldValue) -> Result<T, Option<ConversionError>> {
    match value {
        FieldValue::Scalar(value) => T::carried(value),
        _ => Err(None),
    }
}

fn encode_one<T: CarriedScalar>(field: &T) -> Result<FieldValue, ConversionError> {
    field.managed().map(FieldValue::Scalar)
}

#[expect(
    clippy::ref_option,
    reason = "a codec encodes every field type through a reference to the field"
)]
fn encode_optional<T: CarriedScalar>(field: &Option<T>) -> Result<FieldValue, ConversionError> {
    field
        .as_ref()
        .map_or(Ok(Value::Null), CarriedScalar::managed)
        .map(FieldValue::Scalar)
}

fn decode_optional<T: CarriedScalar>(
    value: FieldValue,
) -> Result<Option<T>, Option<ConversionError>> {
    match value {
        FieldValue::Scalar(Value::Null) => Ok(None),
        FieldValue::Scalar(value) => T::carried(value).map(Some),
        _ => Err(None),
    }
}

fn decode_many<T: CarriedScalar>(value: FieldValue) -> Result<Vec<T>, Option<ConversionError>> {
    match value {
        FieldValue::Scalars(values) => values.into_vec().into_iter().map(T::carried).collect(),
        _ => Err(None),
    }
}

#[expect(
    clippy::ptr_arg,
    reason = "a codec encodes every field type through a reference to the field"
)]
fn encode_many<T: CarriedScalar>(field: &Vec<T>) -> Result<FieldValue, ConversionError> {
    field
        .iter()
        .map(CarriedScalar::managed)
        .collect::<Result<_, _>>()
        .map(FieldValue::Scalars)
}

const fn one<T: CarriedScalar>() -> Codec<T> {
    Codec {
        decode: decode_one::<T>,
        encode: encode_one::<T>,
    }
}

const fn optional<T: CarriedScalar>() -> Codec<Option<T>> {
    Codec {
        decode: decode_optional::<T>,
        encode: encode_optional::<T>,
    }
}

const fn many<T: CarriedScalar>() -> Codec<Vec<T>> {
    Codec {
        decode: decode_many::<T>,
        encode: encode_many::<T>,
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

/// What a field type declares: a scalar attribute or a value object
/// occurrence.
#[doc(hidden)]
#[derive(Debug, Clone, Copy)]
pub enum FieldKind {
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
                const KIND: FieldKind = FieldKind::Scalar(<Self as ScalarFieldType>::SCALAR);
                const CODEC: Codec<Self> = one::<$field_type>();
                type Nested<S> = Unnested;
            }

            impl FieldType for Option<$field_type> {
                const KIND: FieldKind = FieldKind::Scalar(<Self as ScalarFieldType>::SCALAR);
                const CODEC: Codec<Self> = optional::<$field_type>();
                type Nested<S> = Unnested;
            }

            impl FieldType for Vec<$field_type> {
                const KIND: FieldKind = FieldKind::Scalar(<Self as ScalarFieldType>::SCALAR);
                const CODEC: Codec<Self> = many::<$field_type>();
                type Nested<S> = Unnested;
            }

            impl Collection for Vec<$field_type> {
                type Element = $field_type;

                type Tokens<'s> = Field<BoundScope<'s, $field_type>, $field_type, NestedField>;

                fn tokens<'s>() -> Field<BoundScope<'s, $field_type>, $field_type, NestedField> {
                    Field::element()
                }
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
    Timestamp => Kind::Fixed(NeutralType::Timestamp),
    Date => Kind::Fixed(NeutralType::Date),
    Time => Kind::Fixed(NeutralType::Time),
    Uuid => Kind::Fixed(NeutralType::Uuid),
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

const fn occurrence<T: ValueObject>(nullable: bool, multiplicity: Multiplicity) -> FieldKind {
    FieldKind::ValueObject(Occurrence {
        nullable,
        multiplicity,
        source: source::<T>,
    })
}

/// The value object `document` holds: `Err(None)` where its fields are
/// not the ones `T` declares.
fn decode_document<T: ValueObject>(document: DocumentValue) -> Result<T, Option<ConversionError>> {
    T::decode(&mut DocumentReader::new(document, T::ATTRIBUTES))
}

fn encode_document<T: ValueObject>(object: &T) -> Result<DocumentValue, ConversionError> {
    let mut writer = DocumentWriter::default();
    object.encode(&mut writer);
    writer.document()
}

impl<T: ValueObject> FieldType for T {
    const KIND: FieldKind = occurrence::<T>(false, Multiplicity::One);
    type Nested<S> = OnceLock<Arc<T::Fields<S>>>;
    const CODEC: Codec<Self> = Codec {
        decode: |value| match value {
            FieldValue::Document(Some(document)) => decode_document(document),
            _ => Err(None),
        },
        encode: |object| {
            encode_document(object).map(|document| FieldValue::Document(Some(document)))
        },
    };
}

impl<T: ValueObject> FieldType for Option<T> {
    const KIND: FieldKind = occurrence::<T>(true, Multiplicity::One);
    type Nested<S> = OnceLock<Arc<T::Fields<S>>>;
    const CODEC: Codec<Self> = Codec {
        decode: |value| match value {
            FieldValue::Document(document) => document.map(decode_document).transpose(),
            _ => Err(None),
        },
        encode: |object| {
            object
                .as_ref()
                .map(encode_document)
                .transpose()
                .map(FieldValue::Document)
        },
    };
}

impl<T: ValueObject> FieldType for Vec<T> {
    const KIND: FieldKind = occurrence::<T>(false, Multiplicity::Many);
    type Nested<S> = Unnested;
    const CODEC: Codec<Self> = Codec {
        decode: |value| match value {
            FieldValue::Documents(documents) => documents
                .into_vec()
                .into_iter()
                .map(decode_document)
                .collect(),
            _ => Err(None),
        },
        encode: |objects| {
            objects
                .iter()
                .map(encode_document)
                .collect::<Result<_, _>>()
                .map(FieldValue::Documents)
        },
    };
}

/// How many of a value object's fields of type `T` are scalar attributes,
/// which its document holds before its nested value objects: one for a
/// scalar field type, none for a value object's.
#[must_use]
pub const fn attribute_count<T: FieldType>() -> usize {
    match T::KIND {
        FieldKind::Scalar(_) => 1,
        FieldKind::ValueObject(_) => 0,
    }
}

/// A numeric field type, and the most digits its values hold.
#[diagnostic::on_unimplemented(
    message = "`numeric(precision, scale)` declares a numeric field, and `{Self}` is not one",
    label = "not a numeric field"
)]
pub trait NumericFieldType: ScalarFieldType {
    const MAX_PRECISION: u32;
}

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

numeric_field_types! {
    Numeric => u32::MAX,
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
    message = "a primary key is `i32`, `i64`, `String`, `parallax::Uuid` or `uuid::Uuid`, and `{Self}` is none of them",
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

key_field_types!(i32, i64, String, Uuid);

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

/// What a field of type `T` declares on its own.
///
/// # Panics
///
/// When `T` is numeric, whose field declares its `numeric(precision, scale)`.
/// The derive evaluates the call in a constant, so the panic is a compile error.
#[must_use]
pub const fn declared<T: FieldType>() -> Declared {
    match T::KIND {
        FieldKind::Scalar(scalar) => Declared::Attribute(fixed(scalar)),
        FieldKind::ValueObject(occurrence) => Declared::ValueObject(occurrence),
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

/// What a field of an entity declares.
#[doc(hidden)]
#[derive(Debug)]
pub enum DeclaredField {
    Attribute(AttributeDeclaration),
    ValueObject(ValueObjectOccurrence),
}

/// What a field declares, whose declared column is `column` or else its
/// default.
#[must_use]
pub fn field(
    name: &'static str,
    column: Option<&'static str>,
    declared: Declared,
) -> DeclaredField {
    match declared {
        Declared::Attribute(scalar) => DeclaredField::Attribute(attribute(name, column, scalar)),
        Declared::ValueObject(occurrence) => {
            DeclaredField::ValueObject(ValueObjectOccurrence::new(
                name,
                column.map(Cow::Borrowed),
                occurrence.multiplicity,
                occurrence.nullable,
                (occurrence.source)(),
            ))
        }
    }
}

/// What a field of a value object declares.
#[doc(hidden)]
#[derive(Debug)]
pub enum ValueObjectField {
    Attribute(ValueObjectAttributeDeclaration),
    Nested(NestedValueObjectOccurrence),
}

/// What a field of a value object declares, by its name.
#[must_use]
pub fn value_object_field(name: &'static str, declared: Declared) -> ValueObjectField {
    match declared {
        Declared::Attribute(scalar) => {
            ValueObjectField::Attribute(ValueObjectAttributeDeclaration::new(
                name,
                scalar.neutral_type,
                scalar.nullable,
                scalar.multiplicity,
            ))
        }
        Declared::ValueObject(occurrence) => {
            ValueObjectField::Nested(NestedValueObjectOccurrence::new(
                name,
                occurrence.multiplicity,
                occurrence.nullable,
                (occurrence.source)(),
            ))
        }
    }
}

/// A value object's declaration from what its fields declare, each kind in
/// field order.
#[must_use]
pub fn value_object(fields: impl IntoIterator<Item = ValueObjectField>) -> ValueObjectDeclaration {
    let (attributes, nested) = fields.into_iter().fold(
        (Vec::new(), Vec::new()),
        |(mut attributes, mut nested), field| {
            match field {
                ValueObjectField::Attribute(attribute) => attributes.push(attribute),
                ValueObjectField::Nested(occurrence) => nested.push(occurrence),
            }
            (attributes, nested)
        },
    );
    ValueObjectDeclaration::new(attributes, nested)
}

/// The entity declaration with what its fields declare, each kind in field
/// order.
#[must_use]
pub fn with_fields(
    declaration: EntityDeclaration,
    fields: impl IntoIterator<Item = DeclaredField>,
) -> EntityDeclaration {
    let (attributes, value_objects) = fields.into_iter().fold(
        (Vec::new(), Vec::new()),
        |(mut attributes, mut value_objects), field| {
            match field {
                DeclaredField::Attribute(attribute) => attributes.push(attribute),
                DeclaredField::ValueObject(occurrence) => value_objects.push(occurrence),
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
