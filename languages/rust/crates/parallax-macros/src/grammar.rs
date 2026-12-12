//! `#[parallax(..)]` on a struct and its fields, read into a typed header
//! and fields.

use std::collections::HashSet;

use quote::ToTokens;
use syn::ext::IdentExt;
use syn::meta::ParseNestedMeta;
use syn::punctuated::Punctuated;
use syn::{
    Attribute, Data, DeriveInput, Error, Fields, Generics, Ident, LitInt, LitStr, Result, Token,
    Type, Visibility, parenthesized,
};

use crate::canonical_name::canonical_name;

mod relationship;
mod value_object;

pub(crate) use relationship::{FormInput, OrderInput, RelationshipInput};
pub(crate) use value_object::ValueObjectInput;

pub(crate) struct EntityInput {
    pub(crate) ident: Ident,
    pub(crate) vis: Visibility,
    pub(crate) header: Header,
    /// The `#[parallax(parent)]` field, whose type makes the struct a subtype
    /// of that entity.
    pub(crate) parent: Option<ParentInput>,
    pub(crate) fields: Vec<FieldInput>,
}

#[derive(Default)]
pub(crate) struct Header {
    pub(crate) namespace: Option<LitStr>,
    pub(crate) table: Option<LitStr>,
    pub(crate) persistence: Option<Ident>,
    pub(crate) temporality: Option<Ident>,
    pub(crate) version: Option<VersionInput>,
    pub(crate) indices: Vec<IndexInput>,
    pub(crate) strategy: Option<Ident>,
    pub(crate) tag_column: Option<LitStr>,
    pub(crate) role: Option<Ident>,
    pub(crate) tag_value: Option<LitStr>,
    pub(crate) relationships: Vec<RelationshipInput>,
    /// A document layout's structured column.
    pub(crate) storage: Option<LitStr>,
    /// The concrete subtypes at or below an abstract position.
    pub(crate) variants: Option<VariantsInput>,
}

/// `variants(CardPayment, BankTransfer)`: the key, and each concrete
/// subtype's struct with the name of its variant.
pub(crate) struct VariantsInput {
    pub(crate) key: Ident,
    pub(crate) variants: Vec<(Ident, syn::Path)>,
}

/// `optimistic_locking(version: i64, column = "..", name = "..")`.
pub(crate) struct VersionInput {
    pub(crate) ident: Ident,
    pub(crate) ty: Type,
    pub(crate) name: String,
    pub(crate) column: Option<LitStr>,
}

/// `key_sequence("name", batch_size = 50, initial_value = 1, increment_size = 1)`.
pub(crate) struct KeySequenceInput {
    pub(crate) name: LitStr,
    pub(crate) batch_size: Option<i64>,
    pub(crate) initial_value: Option<i64>,
    pub(crate) increment_size: Option<i64>,
}

/// `numeric(precision, scale)`.
pub(crate) struct NumericInput {
    pub(crate) precision: u32,
    pub(crate) scale: u32,
}

pub(crate) struct IndexInput {
    pub(crate) name: LitStr,
    pub(crate) attributes: Vec<Ident>,
    pub(crate) unique: bool,
}

pub(crate) struct ParentInput {
    pub(crate) ident: Ident,
    pub(crate) ty: Type,
}

pub(crate) struct FieldInput {
    pub(crate) ident: Ident,
    pub(crate) ty: Type,
    pub(crate) name: String,
    pub(crate) column: Option<LitStr>,
    pub(crate) primary_key: bool,
    pub(crate) key_sequence: Option<KeySequenceInput>,
    pub(crate) read_only: bool,
    pub(crate) max_length: Option<u32>,
    pub(crate) numeric: Option<NumericInput>,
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
        refuse_generics(&input.generics, "Entity")?;
        let header = parallax_attributes(&input.attrs).try_fold(Header::default(), header_line)?;
        let (parents, fields) = named
            .into_iter()
            .filter_map(|mut field| field.ident.take().map(|ident| (ident, field)))
            .map(|(ident, field)| Member::parse(ident, field))
            .collect::<Result<Vec<_>>>()?
            .into_iter()
            .fold(
                (Vec::new(), Vec::new()),
                |(mut parents, mut fields), member| {
                    match member {
                        Member::Parent(ident, ty) => parents.push((ident, ty)),
                        Member::Field(field) => fields.push(field),
                    }
                    (parents, fields)
                },
            );
        if let Some((second, _)) = parents.get(1) {
            return Err(Error::new_spanned(
                second,
                "a subtype names its one parent in one `#[parallax(parent)]` field",
            ));
        }
        let parent = parents
            .into_iter()
            .next()
            .map(|(ident, ty)| ParentInput { ident, ty });
        refuse_foreign_family_keys(
            &input.ident,
            &header,
            parent.is_some(),
            !fields.is_empty() || header.version.is_some(),
        )?;
        refuse_colliding_names(&fields, header.version.as_ref(), &header.relationships)?;
        refuse_colliding_tokens(&fields, parent.as_ref(), &header.relationships)?;
        Ok(Self {
            ident: input.ident,
            vis: input.vis,
            header,
            parent,
            fields,
        })
    }
}

/// A struct field: a member, or the parent a subtype embeds.
enum Member {
    Parent(Ident, Type),
    Field(FieldInput),
}

impl Member {
    /// The field `#[parallax(parent)]` marks, which carries no other key, or
    /// the member any other field declares.
    fn parse(ident: Ident, field: syn::Field) -> Result<Self> {
        let marks: Vec<&Attribute> = parallax_attributes(&field.attrs)
            .filter(|attribute| {
                attribute
                    .parse_args::<Ident>()
                    .is_ok_and(|key| key == "parent")
            })
            .collect();
        match marks[..] {
            [] => FieldInput::parse(ident, field).map(Self::Field),
            [_] if parallax_attributes(&field.attrs).count() == 1 => {
                Ok(Self::Parent(ident, field.ty))
            }
            _ => Err(Error::new_spanned(
                &ident,
                "a `#[parallax(parent)]` field is the parent alone and carries no other key",
            )),
        }
    }
}

/// Refuses a generic struct: a derive declares one model member for one
/// type, and a generic struct names a type per instantiation.
fn refuse_generics(generics: &Generics, derive: &str) -> Result<()> {
    if generics.params.is_empty() {
        Ok(())
    } else {
        Err(Error::new_spanned(
            generics,
            format!("`#[derive({derive})]` applies to a struct without generic parameters"),
        ))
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

/// A string that names something, which an empty one cannot.
fn nonempty(text: LitStr) -> Result<LitStr> {
    if text.value().is_empty() {
        return Err(Error::new_spanned(text, "this name is empty"));
    }
    Ok(text)
}

/// One of a key's `words`, the descriptor's in snake case.
fn word(meta: &ParseNestedMeta<'_>, words: &[&str], message: &str) -> Result<Ident> {
    let word: Ident = meta.value()?.parse()?;
    if !words.contains(&word.to_string().as_str()) {
        return Err(Error::new_spanned(word, message));
    }
    Ok(word)
}

fn persistence_word(meta: &ParseNestedMeta<'_>) -> Result<Ident> {
    word(
        meta,
        &["read_write", "read_only"],
        "`persistence` is `read_write` or `read_only`",
    )
}

fn temporality_word(meta: &ParseNestedMeta<'_>) -> Result<Ident> {
    word(
        meta,
        &["nontemporal", "transaction_time", "bitemporal"],
        "`temporality` is `nontemporal`, `transaction_time` or `bitemporal`",
    )
}

fn strategy_word(meta: &ParseNestedMeta<'_>) -> Result<Ident> {
    word(
        meta,
        &["table_per_hierarchy", "table_per_concrete_subtype"],
        "`strategy` is `table_per_hierarchy` or `table_per_concrete_subtype`",
    )
}

/// `tag(column = "..")`.
fn tag(meta: &ParseNestedMeta<'_>) -> Result<LitStr> {
    let content;
    parenthesized!(content in meta.input);
    if content.is_empty() {
        return Err(meta.error("a tag names its column in `tag(column = \"..\")`"));
    }
    let key: Ident = content.parse()?;
    if key != "column" {
        return Err(Error::new_spanned(key, "unknown tag key"));
    }
    content.parse::<Token![=]>()?;
    let column = nonempty(content.parse()?)?;
    if !content.is_empty() {
        return Err(content.error("a tag names only its column"));
    }
    Ok(column)
}

/// A member name: its canonical name, or the `name = ".."` override that
/// replaces it, refused unless it is a member identifier.
fn member_name(ident: &Ident, name_override: Option<&LitStr>) -> Result<String> {
    let name =
        name_override.map_or_else(|| canonical_name(&ident.unraw().to_string()), LitStr::value);
    if is_member_identifier(&name) {
        return Ok(name);
    }
    let message = format!(
        "`{name}` is not a member name: it begins with a lowercase letter and continues with letters, digits and underscores"
    );
    Err(match name_override {
        Some(name_override) => Error::new_spanned(name_override, message),
        None => Error::new_spanned(ident, message),
    })
}

/// An integer literal within `bounds`, which `message` states.
fn integer<T>(literal: &LitInt, bounds: impl std::ops::RangeBounds<T>, message: &str) -> Result<T>
where
    T: std::str::FromStr + PartialOrd,
    T::Err: std::fmt::Display,
{
    literal
        .base10_parse::<T>()
        .ok()
        .filter(|value| bounds.contains(value))
        .ok_or_else(|| Error::new_spanned(literal, message))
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
            header.table = once(header.table.as_ref(), nonempty(meta.value()?.parse()?)?, &meta)?;
        } else if meta.path.is_ident("persistence") {
            header.persistence =
                once(header.persistence.as_ref(), persistence_word(&meta)?, &meta)?;
        } else if meta.path.is_ident("temporality") {
            header.temporality =
                once(header.temporality.as_ref(), temporality_word(&meta)?, &meta)?;
        } else if meta.path.is_ident("optimistic_locking") {
            header.version = once(header.version.as_ref(), version(&meta)?, &meta)?;
        } else if meta.path.is_ident("index") {
            header.indices.push(index(&meta)?);
        } else if meta.path.is_ident("strategy") {
            header.strategy = once(header.strategy.as_ref(), strategy_word(&meta)?, &meta)?;
        } else if meta.path.is_ident("tag") {
            header.tag_column = once(header.tag_column.as_ref(), tag(&meta)?, &meta)?;
        } else if meta.path.is_ident("role") {
            let role = word(
                &meta,
                &["abstract_subtype"],
                "`role` is `abstract_subtype`: a root has a `strategy` and a concrete subtype is any other struct with a parent field",
            )?;
            header.role = once(header.role.as_ref(), role, &meta)?;
        } else if meta.path.is_ident("tag_value") {
            header.tag_value = once(header.tag_value.as_ref(), nonempty(meta.value()?.parse()?)?, &meta)?;
        } else if relationship::heads_group(&meta) {
            header.relationships.push(relationship::relationship(&meta)?);
        } else if meta.path.is_ident("storage") {
            header.storage = once(header.storage.as_ref(), relationship::storage(&meta)?, &meta)?;
        } else if meta.path.is_ident("variants") {
            header.variants = once(header.variants.as_ref(), variants(&meta)?, &meta)?;
        } else {
            return Err(meta.error("unknown entity key"));
        }
        Ok(())
    })?;
    Ok(header)
}

/// `variants(A, b::B)`: each a struct's path, whose last segment names its
/// variant.
fn variants(meta: &ParseNestedMeta<'_>) -> Result<VariantsInput> {
    let content;
    parenthesized!(content in meta.input);
    let variants = Punctuated::<syn::Path, Token![,]>::parse_terminated(&content)?
        .into_iter()
        .map(|path| {
            let ident = path
                .segments
                .last()
                .filter(|segment| segment.arguments.is_none())
                .map(|segment| segment.ident.clone())
                .ok_or_else(|| Error::new_spanned(&path, "a variant names a struct by its path"))?;
            Ok((ident, path))
        })
        .collect::<Result<_>>()?;
    Ok(VariantsInput {
        key: meta.path.require_ident()?.clone(),
        variants,
    })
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

/// `optimistic_locking(version: i64, column = "..", name = "..")`.
fn version(meta: &ParseNestedMeta<'_>) -> Result<VersionInput> {
    let content;
    parenthesized!(content in meta.input);
    let ident: Ident = content.parse()?;
    content.parse::<Token![:]>()?;
    let ty: Type = content.parse()?;
    let mut column: Option<LitStr> = None;
    let mut name_override: Option<LitStr> = None;
    while !content.is_empty() {
        content.parse::<Token![,]>()?;
        let key: Ident = content.parse()?;
        let slot = match key.to_string().as_str() {
            "column" => &mut column,
            "name" => &mut name_override,
            _ => return Err(Error::new_spanned(key, "unknown version key")),
        };
        if slot.is_some() {
            return Err(Error::new_spanned(key, "this key is declared twice"));
        }
        content.parse::<Token![=]>()?;
        *slot = Some(nonempty(content.parse()?)?);
    }
    Ok(VersionInput {
        name: member_name(&ident, name_override.as_ref())?,
        ident,
        ty,
        column,
    })
}

/// `key_sequence("name", batch_size = 50, initial_value = 1, increment_size = 1)`.
fn key_sequence(meta: &ParseNestedMeta<'_>) -> Result<KeySequenceInput> {
    const POSITIVE: &str = "this is a count from 1 to 9223372036854775807";
    let content;
    parenthesized!(content in meta.input);
    let mut sequence = KeySequenceInput {
        name: nonempty(content.parse()?)?,
        batch_size: None,
        initial_value: None,
        increment_size: None,
    };
    while !content.is_empty() {
        content.parse::<Token![,]>()?;
        let key: Ident = content.parse()?;
        content.parse::<Token![=]>()?;
        let literal: LitInt = content.parse()?;
        let (slot, value) = match key.to_string().as_str() {
            "batch_size" => (&mut sequence.batch_size, integer(&literal, 1.., POSITIVE)?),
            "initial_value" => (
                &mut sequence.initial_value,
                integer(&literal, .., "this is a 64-bit signed integer")?,
            ),
            "increment_size" => (
                &mut sequence.increment_size,
                integer(&literal, 1.., POSITIVE)?,
            ),
            _ => return Err(Error::new_spanned(key, "unknown key-sequence key")),
        };
        if slot.is_some() {
            return Err(Error::new_spanned(key, "this key is declared twice"));
        }
        *slot = Some(value);
    }
    Ok(sequence)
}

/// `numeric(precision, scale)`. Core's bounds are checked where the derive
/// computes the Neutral Type, by the constructor every frontend shares.
fn numeric(meta: &ParseNestedMeta<'_>) -> Result<NumericInput> {
    const DIGITS: &str = "this is a count of digits";
    let content;
    parenthesized!(content in meta.input);
    let precision: LitInt = content.parse()?;
    content.parse::<Token![,]>()?;
    let scale: LitInt = content.parse()?;
    if !content.is_empty() {
        return Err(content.error("`numeric` takes a precision and a scale"));
    }
    Ok(NumericInput {
        precision: integer(&precision, .., DIGITS)?,
        scale: integer(&scale, .., DIGITS)?,
    })
}

impl FieldInput {
    fn parse(ident: Ident, field: syn::Field) -> Result<Self> {
        let empty = Self {
            name: String::new(),
            ident,
            ty: field.ty,
            column: None,
            primary_key: false,
            key_sequence: None,
            read_only: false,
            max_length: None,
            numeric: None,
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
        let name = member_name(&field.ident, name_override.as_ref())?;
        if let (Some(sequence), false) = (&field.key_sequence, field.primary_key) {
            return Err(Error::new_spanned(
                &sequence.name,
                "`key_sequence(..)` allocates a primary key, and this field is not `primary_key`",
            ));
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
        } else if meta.path.is_ident("key_sequence") {
            self.key_sequence = once(self.key_sequence.as_ref(), key_sequence(meta)?, meta)?;
        } else if meta.path.is_ident("numeric") {
            self.numeric = once(self.numeric.as_ref(), numeric(meta)?, meta)?;
        } else if meta.path.is_ident("read_only") {
            self.read_only = flag_once(self.read_only, meta)?;
        } else if meta.path.is_ident("name") {
            *name_override = once(name_override.as_ref(), meta.value()?.parse()?, meta)?;
        } else if meta.path.is_ident("column") {
            self.column = once(
                self.column.as_ref(),
                nonempty(meta.value()?.parse()?)?,
                meta,
            )?;
        } else if meta.path.is_ident("parent") {
            return Err(meta.error(
                "a `#[parallax(parent)]` field is the parent alone and carries no other key",
            ));
        } else if meta.path.is_ident("max_length") {
            let max_length: LitInt = meta.value()?.parse()?;
            let count = integer(
                &max_length,
                1..=i32::MAX.unsigned_abs(),
                "max_length is a count from 1 to 2147483647",
            )?;
            self.max_length = once(self.max_length.as_ref(), count, meta)?;
        } else {
            return Err(meta.error("unknown field key"));
        }
        Ok(())
    }
}

/// Refuses what the descriptor schema refuses of one entity's family keys:
/// a key the struct's role does not take, a table that role must or must not
/// declare, and a standalone entity without members. The role is the
/// syntax's: a parent field makes a subtype, `role = abstract_subtype` an
/// abstract one, and a `strategy` a root. What depends on the family, such as
/// a concrete subtype's table, is formation's.
fn refuse_foreign_family_keys(
    ident: &Ident,
    header: &Header,
    subtype: bool,
    members: bool,
) -> Result<()> {
    let root = header.strategy.is_some() && !subtype;
    let hierarchy = root
        && header
            .strategy
            .as_ref()
            .is_some_and(|strategy| strategy == "table_per_hierarchy");
    let abstract_subtype = subtype && header.role.is_some();
    let concrete_subtype = subtype && header.role.is_none();
    let standalone = !subtype && header.strategy.is_none();
    let table_required = (standalone || hierarchy) && header.table.is_none();
    let variants = header.variants.as_ref().map(|variants| &variants.key);
    let refusals: [(Option<&dyn ToTokens>, &str); 11] = [
        (
            spanned(!root && !abstract_subtype, variants),
            "only an abstract entity, a root or a `role = abstract_subtype` struct, lists its `variants`",
        ),
        (
            spanned(subtype, header.strategy.as_ref()),
            "a subtype's strategy is its root's, so a struct with a `#[parallax(parent)]` field declares none",
        ),
        (
            spanned(subtype, header.persistence.as_ref()),
            "a subtype's Persistence Mode is its root's, so a struct with a `#[parallax(parent)]` field declares none",
        ),
        (
            spanned(!subtype, header.role.as_ref()),
            "`role = abstract_subtype` declares a subtype, which names its parent in a `#[parallax(parent)]` field",
        ),
        (
            spanned(!hierarchy, header.tag_column.as_ref()),
            "only a `table_per_hierarchy` root names a tag column",
        ),
        (
            spanned(
                hierarchy && header.tag_column.is_none(),
                header.strategy.as_ref(),
            ),
            "a `table_per_hierarchy` root names its tag column in `tag(column = \"..\")`",
        ),
        (
            spanned(!concrete_subtype, header.tag_value.as_ref()),
            "only a concrete subtype, a struct with a `#[parallax(parent)]` field and no `role`, declares a `tag_value`",
        ),
        (
            spanned(standalone && table_required, Some(ident)),
            "a standalone entity declares its `table`",
        ),
        (
            spanned(hierarchy && table_required, Some(ident)),
            "a `table_per_hierarchy` root declares the `table` its family shares",
        ),
        (
            spanned(standalone && !members, Some(ident)),
            "a standalone entity declares at least one member",
        ),
        (
            spanned(
                (root && !hierarchy) || abstract_subtype,
                header.table.as_ref(),
            ),
            "an abstract subtype or a `table_per_concrete_subtype` root owns no rows, so it declares no `table`",
        ),
    ];
    refusals
        .into_iter()
        .find_map(|(spanned, message)| spanned.map(|spanned| Error::new_spanned(spanned, message)))
        .map_or(Ok(()), Err)
}

/// The tokens a refusal points at, when its condition holds and the key is
/// declared.
fn spanned<T: ToTokens>(condition: bool, key: Option<&T>) -> Option<&dyn ToTokens> {
    key.filter(|_| condition).map(|key| key as &dyn ToTokens)
}

/// Refuses a member whose canonical name an earlier one already has: the
/// fields in order, then the version the header declares, then the
/// relationships, which share the members' one namespace.
fn refuse_colliding_names(
    fields: &[FieldInput],
    version: Option<&VersionInput>,
    relationships: &[RelationshipInput],
) -> Result<()> {
    let mut seen = HashSet::new();
    fields
        .iter()
        .map(|field| (&field.ident, field.name.as_str()))
        .chain(version.map(|version| (&version.ident, version.name.as_str())))
        .chain(
            relationships
                .iter()
                .map(|relationship| (&relationship.ident, relationship.name.as_str())),
        )
        .find(|(_, name)| !seen.insert(*name))
        .map_or(Ok(()), |(ident, name)| {
            Err(Error::new_spanned(
                ident,
                format!("another member already has the canonical name `{name}`"),
            ))
        })
}

/// Refuses a relationship declared under the Rust name of a field, the
/// parent field, or an earlier relationship: each is one field of the
/// struct's tokens.
fn refuse_colliding_tokens(
    fields: &[FieldInput],
    parent: Option<&ParentInput>,
    relationships: &[RelationshipInput],
) -> Result<()> {
    let mut seen: HashSet<String> = fields
        .iter()
        .map(|field| &field.ident)
        .chain(parent.map(|parent| &parent.ident))
        .map(|ident| ident.unraw().to_string())
        .collect();
    relationships
        .iter()
        .map(|relationship| &relationship.ident)
        .find(|ident| !seen.insert(ident.unraw().to_string()))
        .map_or(Ok(()), |ident| {
            Err(Error::new_spanned(
                ident,
                format!("another member is already declared as `{}`", ident.unraw()),
            ))
        })
}
