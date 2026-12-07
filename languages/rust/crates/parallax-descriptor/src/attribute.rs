use parallax_core::{AttributeDeclaration, AttributeMetadata, default_column};
use parallax_yaml_json::Document;

use crate::element::{Element, Read};
use crate::export::{Entries, Written, text};
use crate::type_spelling;

pub(crate) fn read(element: &Element<'_>) -> Read<AttributeDeclaration> {
    let neutral_type = type_spelling::read(&element.at("type")?)?;
    Ok(
        AttributeDeclaration::new(element.text("name")?.to_owned(), neutral_type)
            .column(element.optional_text("column")?.map(str::to_owned))
            .primary_key(element.flag("primaryKey")?)
            .nullable(element.flag("nullable")?)
            .read_only(element.flag("readOnly")?)
            .max_length(element.optional_length("maxLength")?),
    )
}

pub(crate) fn write(attribute: AttributeMetadata<'_>) -> Written {
    let column =
        (attribute.column() != default_column(attribute.name())).then(|| text(attribute.column()));
    Entries::default()
        .with("name", text(attribute.name()))
        .with("type", type_spelling::write(attribute.neutral_type()))
        .with_optional("column", column)
        .with_flag("primaryKey", attribute.is_primary_key())
        .with_flag("nullable", attribute.nullable())
        .with_flag("readOnly", attribute.read_only())
        .with_optional(
            "maxLength",
            attribute
                .max_length()
                .map(|max_length| Document::Integer(i64::from(max_length).into())),
        )
        .build()
}
