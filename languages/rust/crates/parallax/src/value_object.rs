use parallax_core::ValueObjectDeclaration;

/// A struct that `#[derive(ValueObject)]` declares as a value object, which
/// a field of an entity or of another value object may hold.
///
/// Only the derive implements it.
pub trait ValueObject: Sized + 'static {
    #[doc(hidden)]
    fn declaration() -> ValueObjectDeclaration;
}
