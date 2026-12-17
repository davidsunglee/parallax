//! `#[derive(ValueObject)]`'s input: a struct of named fields, each a scalar
//! attribute or a nested value object, which only its name and numeric
//! precision configure.

use std::collections::HashSet;

use syn::meta::ParseNestedMeta;
use syn::{Data, DeriveInput, Error, Fields, Ident, LitStr, Result, Type, Visibility};

use super::{NumericInput, field_name, numeric, once, parallax_attributes, refuse_generics};

pub(crate) struct ValueObjectInput {
    pub(crate) vis: Visibility,
    pub(crate) ident: Ident,
    pub(crate) fields: Vec<ValueObjectFieldInput>,
}

pub(crate) struct ValueObjectFieldInput {
    pub(crate) ident: Ident,
    pub(crate) ty: Type,
    pub(crate) name: String,
    pub(crate) numeric: Option<NumericInput>,
}

/// The entity keys a value object's field may not carry, each with why.
const ENTITY_KEYS: [(&str, &str); 6] = [
    (
        "column",
        "a value object's field lives in its occurrence's document; the entity field that holds the value object names its column",
    ),
    (
        "primary_key",
        "a value object has no identity, so no field of it is a primary key",
    ),
    (
        "key_sequence",
        "a value object has no identity, so no field of it is a primary key",
    ),
    (
        "read_only",
        "a value object is written whole with its entity, so no field of it is read-only",
    ),
    (
        "max_length",
        "a value object's field declares no length bound",
    ),
    (
        "parent",
        "a value object has no family, so it names no parent",
    ),
];

impl ValueObjectInput {
    pub(crate) fn parse(input: DeriveInput) -> Result<Self> {
        if let Some(attribute) = parallax_attributes(&input.attrs).next() {
            return Err(Error::new_spanned(
                attribute,
                "a value object declares no header; the entity field that holds it names its column",
            ));
        }
        let named = match input.data {
            Data::Struct(data) => match data.fields {
                Fields::Named(named) => Some(named.named),
                _ => None,
            },
            _ => None,
        }
        .ok_or_else(|| {
            Error::new_spanned(
                &input.ident,
                "`#[derive(ValueObject)]` applies to a struct with named fields",
            )
        })?;
        refuse_generics(&input.generics, "ValueObject")?;
        if named.is_empty() {
            return Err(Error::new_spanned(
                &input.ident,
                "`#[derive(ValueObject)]` applies to a struct with at least one field: a value object holds a field",
            ));
        }
        let fields = named
            .into_iter()
            .filter_map(|mut field| field.ident.take().map(|ident| (ident, field)))
            .map(|(ident, field)| ValueObjectFieldInput::parse(ident, field))
            .collect::<Result<Vec<_>>>()?;
        refuse_colliding_names(&fields)?;
        Ok(Self {
            vis: input.vis,
            ident: input.ident,
            fields,
        })
    }
}

impl ValueObjectFieldInput {
    fn parse(ident: Ident, field: syn::Field) -> Result<Self> {
        let mut name_override: Option<LitStr> = None;
        let mut numeric_input: Option<NumericInput> = None;
        parallax_attributes(&field.attrs).try_for_each(|attribute| {
            attribute
                .parse_nested_meta(|meta| field_key(&meta, &mut name_override, &mut numeric_input))
        })?;
        Ok(Self {
            name: field_name(&ident, name_override.as_ref())?,
            ident,
            ty: field.ty,
            numeric: numeric_input,
        })
    }
}

fn field_key(
    meta: &ParseNestedMeta<'_>,
    name_override: &mut Option<LitStr>,
    numeric_input: &mut Option<NumericInput>,
) -> Result<()> {
    if meta.path.is_ident("name") {
        *name_override = once(name_override.as_ref(), meta.value()?.parse()?, meta)?;
    } else if meta.path.is_ident("numeric") {
        *numeric_input = once(numeric_input.as_ref(), numeric(meta)?, meta)?;
    } else {
        let refusal = ENTITY_KEYS
            .iter()
            .find(|(key, _)| meta.path.is_ident(key))
            .map_or("unknown value object field key", |(_, message)| message);
        return Err(meta.error(refusal));
    }
    Ok(())
}

/// Refuses a field whose canonical name an earlier one already has: scalar
/// and nested fields share the value object's one namespace.
fn refuse_colliding_names(fields: &[ValueObjectFieldInput]) -> Result<()> {
    let mut seen = HashSet::new();
    fields
        .iter()
        .find(|field| !seen.insert(field.name.as_str()))
        .map_or(Ok(()), |field| {
            Err(Error::new_spanned(
                &field.ident,
                format!(
                    "another field already has the canonical name `{}`",
                    field.name
                ),
            ))
        })
}
