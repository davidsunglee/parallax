//! `#[parallax(..)]` on a struct and its fields, read into a typed header
//! and fields.

use std::collections::HashSet;

use syn::ext::IdentExt;
use syn::meta::ParseNestedMeta;
use syn::punctuated::Punctuated;
use syn::{
    Attribute, Data, DeriveInput, Error, Fields, Ident, LitInt, LitStr, Result, Token, Type,
    Visibility, parenthesized,
};

use crate::canonical_name::canonical_name;

pub(crate) struct EntityInput {
    pub(crate) ident: Ident,
    pub(crate) vis: Visibility,
    pub(crate) header: Header,
    pub(crate) fields: Vec<FieldInput>,
}

#[derive(Default)]
pub(crate) struct Header {
    pub(crate) namespace: Option<LitStr>,
    pub(crate) table: Option<LitStr>,
    pub(crate) persistence: Option<Ident>,
    pub(crate) indices: Vec<IndexInput>,
}

pub(crate) struct IndexInput {
    pub(crate) name: LitStr,
    pub(crate) attributes: Vec<Ident>,
    pub(crate) unique: bool,
}

pub(crate) struct FieldInput {
    pub(crate) ident: Ident,
    pub(crate) ty: Type,
    pub(crate) name: String,
    pub(crate) column: Option<LitStr>,
    pub(crate) primary_key: bool,
    pub(crate) read_only: bool,
    pub(crate) max_length: Option<u32>,
}

impl EntityInput {
    pub(crate) fn parse(input: DeriveInput) -> Result<Self> {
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
                "`#[derive(Entity)]` applies to a struct with named fields",
            )
        })?;
        let header = parallax_attributes(&input.attrs).try_fold(Header::default(), header_line)?;
        if header.table.is_none() {
            return Err(Error::new_spanned(
                &input.ident,
                "a standalone entity declares its `table`",
            ));
        }
        let fields = named
            .into_iter()
            .filter_map(|mut field| field.ident.take().map(|ident| (ident, field)))
            .map(|(ident, field)| FieldInput::parse(ident, field))
            .collect::<Result<Vec<_>>>()?;
        refuse_colliding_names(&fields)?;
        Ok(Self {
            ident: input.ident,
            vis: input.vis,
            header,
            fields,
        })
    }
}

fn parallax_attributes(attributes: &[Attribute]) -> impl Iterator<Item = &Attribute> {
    attributes
        .iter()
        .filter(|attribute| attribute.path().is_ident("parallax"))
}

fn once<T>(slot: Option<&T>, value: T, meta: &ParseNestedMeta<'_>) -> Result<Option<T>> {
    match slot {
        Some(_) => Err(meta.error("this key is declared twice")),
        None => Ok(Some(value)),
    }
}

fn flag_once(flag: bool, meta: &ParseNestedMeta<'_>) -> Result<bool> {
    once(flag.then_some(&()), (), meta).map(|_| true)
}

/// A string value that names something, which an empty one cannot.
fn nonempty(meta: &ParseNestedMeta<'_>) -> Result<LitStr> {
    let text: LitStr = meta.value()?.parse()?;
    if text.value().is_empty() {
        return Err(Error::new_spanned(text, "this name is empty"));
    }
    Ok(text)
}

/// The descriptor's `persistence` words, in snake case.
const PERSISTENCE_WORDS: [&str; 2] = ["read_write", "read_only"];

fn persistence_word(meta: &ParseNestedMeta<'_>) -> Result<Ident> {
    let word: Ident = meta.value()?.parse()?;
    if !PERSISTENCE_WORDS.contains(&word.to_string().as_str()) {
        return Err(Error::new_spanned(
            word,
            "`persistence` is `read_write` or `read_only`",
        ));
    }
    Ok(word)
}

/// Whether `name` is a member identifier: a lowercase ASCII letter, then
/// ASCII letters, digits and underscores.
fn is_member_identifier(name: &str) -> bool {
    let mut characters = name.chars();
    characters
        .next()
        .is_some_and(|first| first.is_ascii_lowercase())
        && characters.all(|character| character.is_ascii_alphanumeric() || character == '_')
}

fn header_line(header: Header, attribute: &Attribute) -> Result<Header> {
    let mut header = header;
    attribute.parse_nested_meta(|meta| {
        if meta.path.is_ident("namespace") {
            header.namespace = once(header.namespace.as_ref(), meta.value()?.parse()?, &meta)?;
        } else if meta.path.is_ident("table") {
            header.table = once(header.table.as_ref(), nonempty(&meta)?, &meta)?;
        } else if meta.path.is_ident("persistence") {
            header.persistence =
                once(header.persistence.as_ref(), persistence_word(&meta)?, &meta)?;
        } else if meta.path.is_ident("index") {
            header.indices.push(index(&meta)?);
        } else {
            return Err(meta.error("unknown entity key"));
        }
        Ok(())
    })?;
    Ok(header)
}

/// `index("name", attributes(a, b), unique)`.
fn index(meta: &ParseNestedMeta<'_>) -> Result<IndexInput> {
    let content;
    parenthesized!(content in meta.input);
    let name: LitStr = content.parse()?;
    if !is_member_identifier(&name.value()) {
        let message = format!(
            "`{}` is not an index name: it begins with a lowercase letter and continues with letters, digits and underscores",
            name.value()
        );
        return Err(Error::new_spanned(name, message));
    }
    let mut attributes: Option<Vec<Ident>> = None;
    let mut unique = false;
    while !content.is_empty() {
        content.parse::<Token![,]>()?;
        let key: Ident = content.parse()?;
        let repeated = match key.to_string().as_str() {
            "attributes" => attributes.is_some(),
            "unique" => unique,
            _ => false,
        };
        if repeated {
            return Err(Error::new_spanned(key, "this key is declared twice"));
        }
        if key == "attributes" {
            let members;
            parenthesized!(members in content);
            let members: Vec<Ident> = Punctuated::<Ident, Token![,]>::parse_terminated(&members)?
                .into_iter()
                .collect();
            if members.is_empty() {
                return Err(Error::new_spanned(
                    key,
                    "an index names at least one member",
                ));
            }
            attributes = Some(members);
        } else if key == "unique" {
            unique = true;
        } else {
            return Err(Error::new_spanned(key, "unknown index key"));
        }
    }
    let attributes = attributes.ok_or_else(|| {
        Error::new_spanned(&name, "an index names its members in `attributes(..)`")
    })?;
    Ok(IndexInput {
        name,
        attributes,
        unique,
    })
}

impl FieldInput {
    fn parse(ident: Ident, field: syn::Field) -> Result<Self> {
        let empty = Self {
            name: canonical_name(&ident.unraw().to_string()),
            ident,
            ty: field.ty,
            column: None,
            primary_key: false,
            read_only: false,
            max_length: None,
        };
        let mut name_override = None;
        let field = parallax_attributes(&field.attrs).try_fold(
            empty,
            |field, attribute| -> Result<Self> {
                let mut field = field;
                attribute.parse_nested_meta(|meta| field.member_key(&meta, &mut name_override))?;
                Ok(field)
            },
        )?;
        let name = name_override
            .as_ref()
            .map_or_else(|| field.name.clone(), LitStr::value);
        if !is_member_identifier(&name) {
            let message = format!(
                "`{name}` is not a member name: it begins with a lowercase letter and continues with letters, digits and underscores"
            );
            return Err(match &name_override {
                Some(name_override) => Error::new_spanned(name_override, message),
                None => Error::new_spanned(&field.ident, message),
            });
        }
        Ok(Self { name, ..field })
    }

    fn member_key(
        &mut self,
        meta: &ParseNestedMeta<'_>,
        name_override: &mut Option<LitStr>,
    ) -> Result<()> {
        if meta.path.is_ident("primary_key") {
            self.primary_key = flag_once(self.primary_key, meta)?;
        } else if meta.path.is_ident("read_only") {
            self.read_only = flag_once(self.read_only, meta)?;
        } else if meta.path.is_ident("name") {
            *name_override = once(name_override.as_ref(), meta.value()?.parse()?, meta)?;
        } else if meta.path.is_ident("column") {
            self.column = once(self.column.as_ref(), nonempty(meta)?, meta)?;
        } else if meta.path.is_ident("max_length") {
            let max_length: LitInt = meta.value()?.parse()?;
            let count = max_length
                .base10_parse::<u32>()
                .ok()
                .filter(|max_length| (1..=i32::MAX.unsigned_abs()).contains(max_length))
                .ok_or_else(|| {
                    Error::new_spanned(&max_length, "max_length is a count from 1 to 2147483647")
                })?;
            self.max_length = once(self.max_length.as_ref(), count, meta)?;
        } else {
            return Err(meta.error("unknown field key"));
        }
        Ok(())
    }
}

fn refuse_colliding_names(fields: &[FieldInput]) -> Result<()> {
    let mut seen = HashSet::new();
    fields
        .iter()
        .find(|field| !seen.insert(field.name.as_str()))
        .map_or(Ok(()), |field| {
            Err(Error::new_spanned(
                &field.ident,
                format!(
                    "another member already has the canonical name `{}`",
                    field.name
                ),
            ))
        })
}
