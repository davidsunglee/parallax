use parallax_core::{AttributeDeclaration, NeutralType};

/// A type a field of an entity may have, and the member it declares.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a field type Parallax supports",
    label = "unsupported field type",
    note = "the supported field types are the implementors of `parallax::FieldType`"
)]
pub trait FieldType {
    #[doc(hidden)]
    fn attribute(name: &'static str) -> AttributeDeclaration;
}

macro_rules! scalar_field_types {
    ($($field_type:ty => $neutral_type:expr),* $(,)?) => {
        $(
            impl FieldType for $field_type {
                fn attribute(name: &'static str) -> AttributeDeclaration {
                    AttributeDeclaration::new(name, $neutral_type)
                }
            }
        )*
    };
}

scalar_field_types! {
    i32 => NeutralType::Int32,
    i64 => NeutralType::Int64,
    String => NeutralType::String,
}

/// A field type whose values `max_length` can bound.
#[diagnostic::on_unimplemented(
    message = "`max_length` bounds a string field, and `{Self}` is not one",
    label = "not a string field"
)]
pub trait LengthBounded: FieldType {}

impl LengthBounded for String {}

/// `max_length = count` on a field of type `T`.
#[must_use]
pub const fn max_length<T: LengthBounded>(count: u32) -> Option<u32> {
    Some(count)
}
