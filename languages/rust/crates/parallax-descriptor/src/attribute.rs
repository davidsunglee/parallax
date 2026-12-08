use std::borrow::Cow;

use parallax_core::{
    AttributeDeclaration, AttributeMetadata, Multiplicity, Temporality, default_column,
};
use parallax_yaml_json::Document;

use crate::element::{Element, Read, Vocabulary, both};
use crate::export::{Entries, Written, text};
use crate::{key_generation, type_spelling};

impl Vocabulary for Multiplicity {
    const VALUES: &'static [Self] = &[Self::One, Self::Many];

    fn word(self) -> &'static str {
        match self {
            Self::One => "one",
            Self::Many => "many",
        }
    }
}

/// The attribute, or every value rule it breaks: a type spelling outside
/// core's bounds, and a name an endpoint of `temporality` already bears.
pub(crate) fn read(element: &Element<'_>, temporality: Temporality) -> Read<AttributeDeclaration> {
    let (name, neutral_type) = both(
        authored_name(&element.at("name")?, temporality),
        type_spelling::read(&element.at("type")?),
    )?;
    let generation = element
        .optional_at("pkGeneration")?
        .map(|generation| key_generation::read(&generation))
        .transpose()?;
    Ok(AttributeDeclaration::new(
        name.to_owned(),
        neutral_type,
        element
            .optional_text("column")?
            .map(|column| Cow::Owned(column.to_owned())),
    )
    .primary_key(
        element
            .flag("primaryKey")?
            .then(|| generation.unwrap_or_default()),
    )
    .nullable(element.flag("nullable")?)
    .read_only(element.flag("readOnly")?)
    .max_length(element.optional_length("maxLength")?)
    .optimistic_locking(element.flag("optimisticLocking")?)
    .multiplicity(element.word("multiplicity")?.unwrap_or_default()))
}

fn authored_name<'d>(element: &Element<'d>, temporality: Temporality) -> Read<&'d str> {
    let name = element.as_text()?;
    if temporality.derives_endpoint(name) {
        Err(element.value_refusal(
            "temporal-attribute-declared",
            format!("{name} is an endpoint the entity's temporality derives"),
        ))
    } else {
        Ok(name)
    }
}

pub(crate) fn write(attribute: AttributeMetadata<'_>) -> Written {
    let column =
        (attribute.column() != default_column(attribute.name())).then(|| text(attribute.column()));
    let multiplicity = attribute.multiplicity();
    Entries::default()
        .with("name", text(attribute.name()))
        .with("type", type_spelling::write(attribute.neutral_type()))
        .with_optional(
            "multiplicity",
            (multiplicity != Multiplicity::One).then(|| text(multiplicity.word())),
        )
        .with_optional("column", column)
        .with_flag("primaryKey", attribute.is_primary_key())
        .with_flag("nullable", attribute.nullable())
        .with_optional(
            "maxLength",
            attribute
                .max_length()
                .map(|max_length| Document::Integer(i64::from(max_length).into())),
        )
        .with_flag("readOnly", attribute.read_only())
        .with_flag("optimisticLocking", attribute.optimistic_locking())
        .with_optional(
            "pkGeneration",
            attribute
                .key_generation()
                .and_then(key_generation::write)
                .transpose()?,
        )
        .build()
}

#[cfg(test)]
mod tests;
