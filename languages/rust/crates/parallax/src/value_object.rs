use std::vec;

use parallax_core::{ConversionError, DocumentValue, FieldValue, ValueObjectDeclaration};

use crate::entity::Tokens;
use crate::field_type::{FieldKind, FieldType};

/// A struct that `#[derive(ValueObject)]` declares as a value object, which
/// a field of an entity or of another value object may hold.
///
/// Only the derive implements it.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is neither a value object nor a field type Parallax supports",
    label = "unsupported field type",
    note = "a field holds a supported scalar type or a `#[derive(ValueObject)]` struct, bare, in an `Option` or in a `Vec`; the supported field types are the implementors of `parallax::FieldType`"
)]
pub trait ValueObject: Sized + 'static {
    /// The generated field tokens a query closure reads the value object
    /// through, building predicates of the scope `S`.
    type Fields<S>: Tokens;

    /// How many of its fields are scalar attributes.
    #[doc(hidden)]
    const ATTRIBUTES: usize;

    #[doc(hidden)]
    fn declaration() -> ValueObjectDeclaration;

    /// The value object `reader`'s document holds, its fields read in
    /// declaration order: `Err(None)` where they are not the ones it
    /// declares.
    #[doc(hidden)]
    fn decode(reader: &mut DocumentReader) -> Result<Self, Option<ConversionError>>;

    /// Writes its fields in declaration order.
    #[doc(hidden)]
    fn encode(&self, writer: &mut DocumentWriter);
}

/// One document's fields, which a derived value object reads in
/// declaration order: its scalar attributes, which the document holds
/// first, and its nested value objects, which follow them, each read in
/// its own order however the struct interleaves them.
#[doc(hidden)]
pub struct DocumentReader {
    attributes: vec::IntoIter<FieldValue>,
    nested: vec::IntoIter<FieldValue>,
}

impl DocumentReader {
    /// A reader of `document`, whose first `attributes` fields are scalar
    /// attributes.
    pub(crate) fn new(document: DocumentValue, attributes: usize) -> Self {
        let mut fields = document.into_fields().into_vec();
        let nested = fields.split_off(attributes.min(fields.len()));
        Self {
            attributes: fields.into_iter(),
            nested: nested.into_iter(),
        }
    }

    /// The next field of type `T`.
    ///
    /// # Errors
    ///
    /// `None` where the document holds no field of `T`'s form next, and the
    /// conversion's failure where `T` cannot hold its value.
    pub fn read<T: FieldType>(&mut self) -> Result<T, Option<ConversionError>> {
        let fields = match T::KIND {
            FieldKind::Scalar(_) => &mut self.attributes,
            FieldKind::ValueObject(_) => &mut self.nested,
        };
        T::CODEC.decode(fields.next().ok_or(None)?)
    }
}

/// The fields of a value object a derived struct writes in declaration
/// order, each kind kept in its own order, and the first that Parallax
/// cannot store.
#[doc(hidden)]
#[derive(Default)]
pub struct DocumentWriter {
    attributes: Vec<FieldValue>,
    nested: Vec<FieldValue>,
    unstorable: Option<ConversionError>,
}

impl DocumentWriter {
    pub fn write<T: FieldType>(&mut self, field: &T) {
        let fields = match T::KIND {
            FieldKind::Scalar(_) => &mut self.attributes,
            FieldKind::ValueObject(_) => &mut self.nested,
        };
        match T::CODEC.encode(field) {
            Ok(value) => fields.push(value),
            Err(failure) => {
                self.unstorable.get_or_insert(failure);
            }
        }
    }

    /// The document of every field written, scalar attributes first.
    pub(crate) fn document(self) -> Result<DocumentValue, ConversionError> {
        match self.unstorable {
            Some(failure) => Err(failure),
            None => Ok(DocumentValue::new(
                self.attributes
                    .into_iter()
                    .chain(self.nested)
                    .collect::<Vec<_>>(),
            )),
        }
    }
}
