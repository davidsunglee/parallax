//! A value object occurrence, read and written in one place. A descriptor
//! writes each occurrence's whole shape where it occurs, and export writes
//! it in full at every occurrence, however many share one declaration. Both
//! walks follow the nesting, which the parser bounds for a document and an
//! accepted model holds acyclic and at most 32 levels deep.

use std::borrow::Cow;

use parallax_core::{
    Multiplicity, NestedValueObjectMetadata, NestedValueObjectOccurrence,
    ValueObjectAttributeDeclaration, ValueObjectAttributeMetadata, ValueObjectDeclaration,
    ValueObjectMetadata, ValueObjectOccurrence, ValueObjectSource,
};

use crate::element::{Element, ElementResult, Vocabulary, both};
use crate::entity::nonempty;
use crate::export::{Entries, Written, text, written_sequence};
use crate::type_spelling;

pub(crate) fn read(element: &Element<'_>) -> ElementResult<ValueObjectOccurrence> {
    let shape = shape(element)?;
    Ok(ValueObjectOccurrence::new(
        element.text("name")?.to_owned(),
        element
            .optional_text("column")?
            .map(|column| Cow::Owned(column.to_owned())),
        element.word("multiplicity")?.unwrap_or_default(),
        element.flag("nullable")?,
        ValueObjectSource::Inline(Box::new(shape)),
    ))
}

fn read_nested(element: &Element<'_>) -> ElementResult<NestedValueObjectOccurrence> {
    let shape = shape(element)?;
    Ok(NestedValueObjectOccurrence::new(
        element.text("name")?.to_owned(),
        element.word("multiplicity")?.unwrap_or_default(),
        element.flag("nullable")?,
        ValueObjectSource::Inline(Box::new(shape)),
    ))
}

/// The occurrence's attributes and nested occurrences, combining the errors
/// of both.
fn shape(element: &Element<'_>) -> ElementResult<ValueObjectDeclaration> {
    let (attributes, nested) = both(
        element.each("attributes", read_attribute),
        element.each("valueObjects", read_nested),
    )?;
    Ok(ValueObjectDeclaration::new(attributes, nested))
}

fn read_attribute(element: &Element<'_>) -> ElementResult<ValueObjectAttributeDeclaration> {
    let name = element.text("name")?.to_owned();
    Ok(ValueObjectAttributeDeclaration::new(
        name,
        type_spelling::read(&element.at("type")?)?,
        element.flag("nullable")?,
        element.word("multiplicity")?.unwrap_or_default(),
    ))
}

pub(crate) fn write(value_object: ValueObjectMetadata<'_>) -> Written {
    let attributes = value_object
        .attributes()
        .map(|attribute| write_attribute(&attribute));
    let attributes = written_sequence(attributes)?;
    let nested = value_object
        .value_objects()
        .map(|nested| write_nested(&nested));
    let nested = written_sequence(nested)?;
    Entries::default()
        .with("name", text(value_object.name()))
        .with_optional("column", value_object.column_override().map(text))
        .with_flag("nullable", value_object.nullable())
        .with_optional("multiplicity", multiplicity(value_object.multiplicity()))
        .with_optional("attributes", nonempty(attributes))
        .with_optional("valueObjects", nonempty(nested))
        .build()
}

fn write_nested(value_object: &NestedValueObjectMetadata<'_>) -> Written {
    let attributes = value_object
        .attributes()
        .map(|attribute| write_attribute(&attribute));
    let attributes = written_sequence(attributes)?;
    let nested = value_object
        .value_objects()
        .map(|nested| write_nested(&nested));
    let nested = written_sequence(nested)?;
    Entries::default()
        .with("name", text(value_object.name()))
        .with_flag("nullable", value_object.nullable())
        .with_optional("multiplicity", multiplicity(value_object.multiplicity()))
        .with_optional("attributes", nonempty(attributes))
        .with_optional("valueObjects", nonempty(nested))
        .build()
}

fn write_attribute(attribute: &ValueObjectAttributeMetadata<'_>) -> Written {
    Entries::default()
        .with("name", text(attribute.name()))
        .with("type", type_spelling::write(attribute.neutral_type()))
        .with_optional("multiplicity", multiplicity(attribute.multiplicity()))
        .with_flag("nullable", attribute.nullable())
        .build()
}

fn multiplicity(multiplicity: Multiplicity) -> Option<parallax_yaml_json::JsonValue> {
    (multiplicity != Multiplicity::One).then(|| text(multiplicity.word()))
}
