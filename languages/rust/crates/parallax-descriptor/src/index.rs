use parallax_core::{IndexDeclaration, IndexMetadata};
use parallax_yaml_json::Document;

use crate::element::{Element, Read};
use crate::export::{Entries, Written, text};

pub(crate) fn read(element: &Element<'_>) -> Read<IndexDeclaration> {
    let attributes = element.each("attributes", |component| {
        component.as_text().map(str::to_owned)
    })?;
    Ok(IndexDeclaration::new(
        element.text("name")?.to_owned(),
        attributes,
        element.flag("unique")?,
    ))
}

pub(crate) fn write(index: IndexMetadata<'_>) -> Written {
    let attributes = index
        .attributes()
        .map(|attribute| text(attribute.name()))
        .collect();
    Entries::default()
        .with("name", text(index.name()))
        .with("attributes", Document::Sequence(attributes))
        .with_flag("unique", index.unique())
        .build()
}
