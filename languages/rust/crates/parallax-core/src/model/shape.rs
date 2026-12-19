//! Field shapes: what a field holds and how a value object nests, as the
//! one description a document is read, written and compared by.

use std::collections::HashMap;
use std::sync::Arc;

use super::declaration::Multiplicity;
use super::domain_model::ShapeId;
use super::identity::Name;
use super::metadata::{
    AttributeMetadata, NestedValueObjectMetadata, ValueObjectAttributeMetadata, ValueObjectMetadata,
};
use crate::value::NeutralType;

/// A document's shape: a value object's fields, its scalar attributes first
/// and its nested value objects after them, each kind in declaration order,
/// or the fields an entity's shared document holds, in field order.
#[derive(Debug, PartialEq, Eq)]
pub struct DocumentShape {
    fields: Box<[FieldShape]>,
}

/// One field's shape: its declared name, whether it may hold no value, and
/// its form.
#[derive(Debug, PartialEq, Eq)]
pub struct FieldShape {
    name: Name,
    nullable: bool,
    form: FieldForm,
}

/// What a field holds: one scalar, a collection of scalars, one value
/// object, or a collection of value objects.
#[derive(Debug, PartialEq, Eq)]
pub enum FieldForm {
    Scalar(NeutralType),
    Scalars(NeutralType),
    Document(Arc<DocumentShape>),
    Documents(Arc<DocumentShape>),
}

impl DocumentShape {
    /// The shape of a document holding `fields`, in their order.
    pub(crate) fn of(fields: impl IntoIterator<Item = FieldShape>) -> Self {
        Self {
            fields: fields.into_iter().collect(),
        }
    }

    /// Each field's shape, in the value object's field order.
    #[must_use]
    pub fn fields(&self) -> &[FieldShape] {
        &self.fields
    }

    /// The position in [`fields`](Self::fields) of the field named `name`.
    #[must_use]
    pub fn position(&self, name: &str) -> Option<usize> {
        self.fields.iter().position(|field| field.name() == name)
    }
}

impl FieldShape {
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Whether the field may hold no value: a nullable scalar or a nullable
    /// value object. A collection is never null, and holds no value as
    /// empty.
    #[must_use]
    pub fn nullable(&self) -> bool {
        self.nullable
    }

    #[must_use]
    pub fn form(&self) -> &FieldForm {
        &self.form
    }

    /// The shape of an entity's scalar attribute.
    pub(crate) fn attribute(attribute: AttributeMetadata<'_>) -> Self {
        Self::scalar(
            attribute.name().to_owned().into(),
            attribute.nullable(),
            attribute.neutral_type(),
            attribute.multiplicity(),
        )
    }

    fn scalar(
        name: Name,
        nullable: bool,
        neutral_type: NeutralType,
        multiplicity: Multiplicity,
    ) -> Self {
        let (nullable, form) = match multiplicity {
            Multiplicity::One => (nullable, FieldForm::Scalar(neutral_type)),
            Multiplicity::Many => (false, FieldForm::Scalars(neutral_type)),
        };
        Self {
            name,
            nullable,
            form,
        }
    }

    fn occurrence(
        name: Name,
        nullable: bool,
        multiplicity: Multiplicity,
        document: Arc<DocumentShape>,
    ) -> Self {
        let (nullable, form) = match multiplicity {
            Multiplicity::One => (nullable, FieldForm::Document(document)),
            Multiplicity::Many => (false, FieldForm::Documents(document)),
        };
        Self {
            name,
            nullable,
            form,
        }
    }
}

/// The document shapes one formation builds, each value object shape once
/// however many occurrences share it.
#[derive(Default)]
pub(crate) struct Shapes(HashMap<ShapeId, Arc<DocumentShape>>);

impl Shapes {
    /// The shape of an entity's value object occurrence.
    pub(crate) fn value_object(&mut self, occurrence: ValueObjectMetadata<'_>) -> FieldShape {
        let document = self.document(
            occurrence.shape(),
            occurrence.attributes(),
            occurrence.value_objects(),
        );
        FieldShape::occurrence(
            occurrence.name().to_owned().into(),
            occurrence.nullable(),
            occurrence.multiplicity(),
            document,
        )
    }

    fn nested(&mut self, occurrence: &NestedValueObjectMetadata<'_>) -> FieldShape {
        let document = self.document(
            occurrence.shape(),
            occurrence.attributes(),
            occurrence.value_objects(),
        );
        FieldShape::occurrence(
            occurrence.name().to_owned().into(),
            occurrence.nullable(),
            occurrence.multiplicity(),
            document,
        )
    }

    /// The shape of `id`, built from its attributes and nested occurrences
    /// the first time it is asked for. An accepted model holds no shape
    /// that contains itself, so the walk ends.
    fn document<'m>(
        &mut self,
        id: ShapeId,
        attributes: impl Iterator<Item = ValueObjectAttributeMetadata<'m>>,
        nested: impl Iterator<Item = NestedValueObjectMetadata<'m>>,
    ) -> Arc<DocumentShape> {
        if let Some(shape) = self.0.get(&id) {
            return Arc::clone(shape);
        }
        let attributes = attributes.map(|attribute| {
            FieldShape::scalar(
                attribute.name().to_owned().into(),
                attribute.nullable(),
                attribute.neutral_type(),
                attribute.multiplicity(),
            )
        });
        let nested: Vec<NestedValueObjectMetadata<'m>> = nested.collect();
        let fields: Vec<FieldShape> = attributes
            .collect::<Vec<_>>()
            .into_iter()
            .chain(nested.iter().map(|occurrence| self.nested(occurrence)))
            .collect();
        let shape = Arc::new(DocumentShape::of(fields));
        self.0.insert(id, Arc::clone(&shape));
        shape
    }
}
