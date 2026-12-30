//! The relationship groups of a struct's header: `one_to_many(..)`,
//! `many_to_one(..)`, `one_to_one(..)` and `reverse_of(..)`.

use proc_macro2::TokenStream;
use quote::{ToTokens, format_ident};
use syn::ext::IdentExt;
use syn::meta::ParseNestedMeta;
use syn::parse::ParseStream;
use syn::punctuated::Punctuated;
use syn::{Error, Ident, LitStr, Result, Token, Type, parenthesized, token};

use super::{field_name, nonempty};

/// The method names a node handle reserves, which a relationship's accessor
/// would hide.
const RESERVED: [&str; 10] = [
    "version",
    "edit",
    "to_wire",
    "variant",
    "view",
    "valid_start",
    "valid_end",
    "tx_start",
    "tx_end",
    "temporal_pin",
];

/// The method names a relationship's token or a family member's tokens
/// have, which would hide a relationship of the entity they reach.
const TOKEN_METHODS: [&str; 12] = [
    "exists",
    "not_exists",
    "exists_where",
    "not_exists_where",
    "any",
    "all",
    "none",
    "is_empty",
    "not_empty",
    "narrow",
    "is_a",
    "is_a_where",
];

pub(crate) struct RelationshipInput {
    pub(crate) ident: Ident,
    /// The entity the relationship reaches: a defining one's target, or the
    /// entity that declares a reverse one's peer.
    pub(crate) target: Type,
    pub(crate) name: String,
    pub(crate) form: FormInput,
    pub(crate) order_by: Vec<OrderInput>,
}

pub(crate) enum FormInput {
    /// `join(source = target)`, a token of the declaring struct and one of
    /// the target's.
    Defining {
        cardinality: Ident,
        source: FieldTokenPath,
        target_field: FieldTokenPath,
        dependent: bool,
    },
    /// The relationship of the target the group names after its dot.
    Reverse { relationship: Ident },
}

/// One ordering term: a token of the reached struct and the
/// `SortDirection` and `NullPlacement` variants its modifiers state.
pub(crate) struct OrderInput {
    pub(crate) field: FieldTokenPath,
    pub(crate) direction: Option<Ident>,
    pub(crate) nulls: Option<Ident>,
}

/// A token of a struct's `FIELDS`, `a`, or one an embedded parent's tokens
/// hold, `parent.a`, the path a flat name cannot reach.
pub(crate) struct FieldTokenPath(Vec<Ident>);

impl FieldTokenPath {
    /// The segments up to an ordering modifier, which a parenthesis follows.
    fn parse(input: ParseStream<'_>) -> Result<Self> {
        let mut segments = vec![input.parse::<Ident>()?];
        while input.peek(Token![.]) && !heads_modifier(input) {
            input.parse::<Token![.]>()?;
            segments.push(input.parse()?);
        }
        Ok(Self(segments))
    }
}

impl ToTokens for FieldTokenPath {
    fn to_tokens(&self, tokens: &mut TokenStream) {
        let segments = &self.0;
        tokens.extend(quote::quote!(#(#segments).*));
    }
}

fn heads_modifier(input: ParseStream<'_>) -> bool {
    let fork = input.fork();
    fork.parse::<Token![.]>().is_ok()
        && fork.call(Ident::parse_any).is_ok()
        && fork.peek(token::Paren)
}

/// Whether the key heads a relationship group.
pub(crate) fn heads_group(meta: &ParseNestedMeta<'_>) -> bool {
    ["one_to_many", "many_to_one", "one_to_one", "reverse_of"]
        .iter()
        .any(|word| meta.path.is_ident(word))
}

/// The group `meta` heads: `cardinality(name: Target, join(a = b), ..)` or
/// `reverse_of(name: Target.relationship, ..)`.
pub(crate) fn relationship(meta: &ParseNestedMeta<'_>) -> Result<RelationshipInput> {
    let head = meta.path.require_ident()?.clone();
    let reverse = head == "reverse_of";
    let content;
    parenthesized!(content in meta.input);
    let ident: Ident = content.parse()?;
    content.parse::<Token![:]>()?;
    let target: Type = content.parse()?;
    let relationship = if reverse {
        content.parse::<Token![.]>()?;
        Some(content.parse()?)
    } else {
        None
    };
    let keys = Keys::parse(&content, reverse)?;
    let form = if let Some(relationship) = relationship {
        FormInput::Reverse { relationship }
    } else {
        let (source, target_field) = keys.join.ok_or_else(|| {
            Error::new_spanned(&ident, "a defining relationship names its `join(a = b)`")
        })?;
        FormInput::Defining {
            cardinality: head,
            source,
            target_field,
            dependent: keys.dependent,
        }
    };
    let unraw = ident.unraw().to_string();
    if RESERVED.contains(&unraw.as_str()) {
        let message = format!(
            "`{unraw}` is a method every node handle has, so no relationship takes the name"
        );
        return Err(Error::new_spanned(ident, message));
    }
    if TOKEN_METHODS.contains(&unraw.as_str()) {
        let message = format!(
            "`{unraw}` is a method of a relationship's token, so no relationship takes the name"
        );
        return Err(Error::new_spanned(ident, message));
    }
    Ok(RelationshipInput {
        name: field_name(&ident, keys.name.as_ref())?,
        ident,
        target,
        form,
        order_by: keys.order_by,
    })
}

/// The keys after a group's target, each at most once.
#[derive(Default)]
struct Keys {
    join: Option<(FieldTokenPath, FieldTokenPath)>,
    order_by: Vec<OrderInput>,
    dependent: bool,
    name: Option<LitStr>,
}

impl Keys {
    fn parse(content: ParseStream<'_>, reverse: bool) -> Result<Self> {
        let mut keys = Self::default();
        while !content.is_empty() {
            content.parse::<Token![,]>()?;
            let key: Ident = content.parse()?;
            let repeated = match key.to_string().as_str() {
                "join" | "dependent" if reverse => {
                    return Err(Error::new_spanned(
                        key,
                        "a reverse relationship's join and dependence are its defining peer's",
                    ));
                }
                "join" => keys.join.is_some(),
                "order_by" => !keys.order_by.is_empty(),
                "dependent" => keys.dependent,
                "name" => keys.name.is_some(),
                _ => return Err(Error::new_spanned(key, "unknown relationship key")),
            };
            if repeated {
                return Err(Error::new_spanned(key, "this key is declared twice"));
            }
            if key == "join" {
                keys.join = Some(join(content)?);
            } else if key == "order_by" {
                keys.order_by = order_by(content, &key)?;
            } else if key == "dependent" {
                keys.dependent = true;
            } else {
                content.parse::<Token![=]>()?;
                keys.name = Some(content.parse()?);
            }
        }
        Ok(keys)
    }
}

/// `join(a = b)`.
fn join(content: ParseStream<'_>) -> Result<(FieldTokenPath, FieldTokenPath)> {
    let pair;
    parenthesized!(pair in content);
    let source = FieldTokenPath::parse(&pair)?;
    pair.parse::<Token![=]>()?;
    let target = FieldTokenPath::parse(&pair)?;
    if !pair.is_empty() {
        return Err(pair.error("a join pairs one field with one field"));
    }
    Ok((source, target))
}

/// `order_by(a, b.desc().nulls_first())`.
fn order_by(content: ParseStream<'_>, key: &Ident) -> Result<Vec<OrderInput>> {
    let terms;
    parenthesized!(terms in content);
    let terms: Vec<OrderInput> =
        Punctuated::<OrderInput, Token![,]>::parse_terminated_with(&terms, order_term)?
            .into_iter()
            .collect();
    if terms.is_empty() {
        return Err(Error::new_spanned(
            key,
            "an ordering names at least one field",
        ));
    }
    Ok(terms)
}

/// A token and its modifiers: one direction, `.asc()` or `.desc()`, and one
/// null placement, `.nulls_first()` or `.nulls_last()`. An omitted one is
/// left to core's default.
fn order_term(input: ParseStream<'_>) -> Result<OrderInput> {
    let field = FieldTokenPath::parse(input)?;
    let mut direction: Option<Ident> = None;
    let mut nulls: Option<Ident> = None;
    while input.peek(Token![.]) {
        input.parse::<Token![.]>()?;
        let modifier: Ident = input.parse()?;
        let empty;
        parenthesized!(empty in input);
        if !empty.is_empty() {
            return Err(empty.error("an ordering modifier takes no argument"));
        }
        let (slot, variant) = match modifier.to_string().as_str() {
            "asc" => (&mut direction, "Ascending"),
            "desc" => (&mut direction, "Descending"),
            "nulls_first" => (&mut nulls, "NullsFirst"),
            "nulls_last" => (&mut nulls, "NullsLast"),
            _ => {
                return Err(Error::new_spanned(
                    modifier,
                    "an ordering modifier is `asc()`, `desc()`, `nulls_first()` or `nulls_last()`",
                ));
            }
        };
        if slot.is_some() {
            return Err(Error::new_spanned(
                modifier,
                "this term already states this modifier's choice",
            ));
        }
        *slot = Some(format_ident!("{variant}", span = modifier.span()));
    }
    Ok(OrderInput {
        field,
        direction,
        nulls,
    })
}

/// `storage(document(column = ".."))`, the structured column's name.
pub(crate) fn storage(meta: &ParseNestedMeta<'_>) -> Result<LitStr> {
    let content;
    parenthesized!(content in meta.input);
    let kind: Ident = content.parse()?;
    if kind != "document" {
        return Err(Error::new_spanned(
            kind,
            "a storage policy is `document(column = \"..\")`: columns, the default, has no spelling",
        ));
    }
    let document;
    parenthesized!(document in content);
    if document.is_empty() {
        return Err(Error::new_spanned(
            kind,
            "a document storage policy names its column in `column = \"..\"`",
        ));
    }
    let key: Ident = document.parse()?;
    if key != "column" {
        return Err(Error::new_spanned(
            key,
            "a document storage policy names only its column",
        ));
    }
    document.parse::<Token![=]>()?;
    let column = nonempty(document.parse()?)?;
    if !document.is_empty() {
        return Err(document.error("a document storage policy names only its column"));
    }
    if !content.is_empty() {
        return Err(content.error("a storage policy is one document"));
    }
    Ok(column)
}
