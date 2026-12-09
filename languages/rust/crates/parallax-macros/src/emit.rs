//! The items `#[derive(Entity)]` generates beside the struct.

use proc_macro2::{Ident, Literal, TokenStream};
use quote::{ToTokens, format_ident, quote, quote_spanned};
use syn::ext::IdentExt;
use syn::spanned::Spanned;

use crate::canonical_name::variant_name;
use crate::grammar::{
    EntityInput, FieldInput, FormInput, IndexInput, KeySequenceInput, NumericInput, OrderInput,
    ParentInput, RelationshipInput, ValueObjectInput, VersionInput,
};

pub(crate) fn entity(entity: &EntityInput) -> TokenStream {
    let ident = &entity.ident;
    let vis = &entity.vis;
    let entity_name = ident.unraw().to_string();
    let fields_ident = format_ident!("{entity_name}Fields");
    let (token_types, token_values): (Vec<_>, Vec<_>) = tokens(entity).unzip();
    let namespace = optional_text(entity.header.namespace.as_ref());
    let policies = policies(entity);
    let (facts, members): (Vec<_>, Vec<_>) = entity
        .fields
        .iter()
        .enumerate()
        .map(|(position, field)| {
            let ty = named_type(ident, position, &field.ty);
            let fact = fact(field, &ty);
            let member = member(field, &ty, &quote!(const { #fact }));
            (fact, member)
        })
        .unzip();
    let facts = evaluated(&facts);
    let version = entity.header.version.as_ref().map(|header| {
        let version = version(header);
        quote!(.attributes([#version]))
    });
    let relationships = (!entity.header.relationships.is_empty()).then(|| {
        let relationships = entity.header.relationships.iter().map(relationship);
        quote!(.relationships([#(#relationships),*]))
    });
    let indices = (!entity.header.indices.is_empty()).then(|| {
        let indices = entity.header.indices.iter().map(index);
        quote!(.indices([#(#indices),*]))
    });
    let inheritance = inheritance(entity);
    let inherited_tokens = inherited_tokens(entity, &fields_ident);
    let named_types = named_types(ident, authored_types(entity));
    let (decode, encode) = codec(entity);
    let framework_owned = framework_owned(entity);
    let draft_ident = format_ident!("{entity_name}Draft");
    let Draft {
        items: draft,
        encode: encode_draft,
    } = draft(entity, &draft_ident);
    let fields_doc = format!("The field tokens of [`{entity_name}`].");
    quote! {
        #[doc = #fields_doc]
        #vis struct #fields_ident {
            #(#token_types)*
        }

        #inherited_tokens

        #draft

        #named_types

        #facts

        #[automatically_derived]
        impl ::parallax::Entity for #ident {
            type Fields = #fields_ident;
            const FIELDS: #fields_ident = #fields_ident {
                #(#token_values)*
            };
            const IDENTITY: ::parallax::EntityIdentity =
                ::parallax::EntityIdentity::new(#namespace, #entity_name);
            type Draft = #draft_ident;
            type FrameworkOwned = #framework_owned;

            fn declaration() -> ::parallax::__private::EntityDeclaration {
                ::parallax::__private::with_members(
                    ::parallax::__private::EntityDeclaration::new(<Self as ::parallax::Entity>::IDENTITY)
                        #policies,
                    [#(#members),*],
                )
                    #version
                    #relationships
                    #indices
                    #inheritance
            }

            fn decode(
                reader: &mut ::parallax::__private::MemberReader<'_>,
            ) -> ::core::result::Result<Self, ::parallax::Error> {
                #decode
            }

            fn encode(&self, writer: &mut ::parallax::__private::MemberWriter<'_>) {
                #encode
            }

            fn encode_draft(
                draft: &Self::Draft,
                writer: &mut ::parallax::__private::MemberWriter<'_>,
            ) {
                #encode_draft
            }
        }
    }
}

/// A subtype's parent, and the tokens of its parent's fields, which its own
/// tokens dereference to.
fn inherited_tokens(entity: &EntityInput, fields_ident: &Ident) -> Option<TokenStream> {
    let ident = &entity.ident;
    entity
        .parent
        .as_ref()
        .map(|ParentInput { ident: field, ty }| {
            let parent = parent_type(entity, ty);
            quote! {
                #[automatically_derived]
                impl ::parallax::__private::Subtype for #ident {
                    type Parent = #ty;
                }

                #[automatically_derived]
                impl ::core::ops::Deref for #fields_ident {
                    type Target = <#parent as ::parallax::Entity>::Fields;

                    fn deref(&self) -> &Self::Target {
                        &self.#field
                    }
                }
            }
        })
}

/// The draft struct with what it inherits, and the body of `encode_draft`.
struct Draft {
    items: TokenStream,
    encode: TokenStream,
}

/// The draft of an entity: an assignment for each field that is neither a
/// key nor read-only, in declaration order, after the parent's draft, which
/// the draft dereferences to. Its encoder writes each member in member
/// order, passing over every member the draft does not hold.
fn draft(entity: &EntityInput, draft_ident: &Ident) -> Draft {
    let ident = &entity.ident;
    let (fields, writes): (Vec<_>, Vec<_>) = entity
        .fields
        .iter()
        .enumerate()
        .map(|(position, field)| {
            let ty = named_type(ident, position, &field.ty);
            let name = &field.ident;
            if field.primary_key || field.read_only {
                (None, quote!(writer.skip();))
            } else {
                let doc = format!(
                    "The assignment of the `{}` field, of type {}.",
                    name.unraw(),
                    code_span(&field.ty)
                );
                (
                    Some(quote!(#[doc = #doc] pub #name: ::parallax::Assignment<#ty>,)),
                    quote!(writer.assign::<#ty>(&draft.#name);),
                )
            }
        })
        .unzip();
    let parent = entity
        .parent
        .as_ref()
        .map(|ParentInput { ident: field, ty }| {
            let parent = parent_type(entity, ty);
            let doc = format!(
                "The draft of the parent field `{}`, of type {}.",
                field.unraw(),
                code_span(ty)
            );
            let inherited = quote! {
                #[automatically_derived]
                impl ::core::ops::Deref for #draft_ident {
                    type Target = <#parent as ::parallax::Entity>::Draft;

                    fn deref(&self) -> &Self::Target {
                        &self.#field
                    }
                }

                #[automatically_derived]
                impl ::core::ops::DerefMut for #draft_ident {
                    fn deref_mut(&mut self) -> &mut Self::Target {
                        &mut self.#field
                    }
                }
            };
            (
                quote!(#[doc = #doc] pub #field: <#parent as ::parallax::Entity>::Draft,),
                quote!(<#parent as ::parallax::Entity>::encode_draft(&draft.#field, writer);),
                inherited,
            )
        });
    let reads_draft = parent.is_some() || fields.iter().any(Option::is_some);
    let unread = (!reads_draft).then(|| quote!(let _ = draft;));
    let (parent_field, parent_write, inherited) = match parent {
        Some((field, write, inherited)) => (Some(field), Some(write), Some(inherited)),
        None => (None, None, None),
    };
    let fields = fields.into_iter().flatten().chain(parent_field);
    let vis = &entity.vis;
    let doc = format!(
        "The editable fields of [`{}`], which an edit assigns.",
        ident.unraw()
    );
    Draft {
        items: quote! {
            #[doc = #doc]
            #[derive(::core::default::Default)]
            #vis struct #draft_ident {
                #(#fields)*
            }

            #inherited
        },
        encode: quote!(#unread #parent_write #(#writes)*),
    }
}

/// The framework-owned members a snapshot stores beside the struct: its own
/// header's version, or what a subtype's parent stores.
fn framework_owned(entity: &EntityInput) -> TokenStream {
    match (&entity.parent, &entity.header.version) {
        (Some(ParentInput { ty, .. }), _) => {
            let parent = parent_type(entity, ty);
            quote!(<#parent as ::parallax::Entity>::FrameworkOwned)
        }
        (None, Some(_)) => quote!(::parallax::__private::ExplicitVersion),
        (None, None) => quote!(::parallax::__private::Unversioned),
    }
}

/// The bodies of `decode` and `encode`, which read and write the members in
/// member order: the parent's, then each field's in declaration order.
fn codec(entity: &EntityInput) -> (TokenStream, TokenStream) {
    let ident = &entity.ident;
    let (parent_read, parent_write) = entity
        .parent
        .as_ref()
        .map(|ParentInput { ident: field, ty }| {
            let parent = parent_type(entity, ty);
            (
                quote!(#field: <#parent as ::parallax::Entity>::decode(reader)?,),
                quote!(::parallax::Entity::encode(&self.#field, writer);),
            )
        })
        .unzip();
    let (reads, writes): (Vec<_>, Vec<_>) = entity
        .fields
        .iter()
        .enumerate()
        .map(
            |(
                position,
                FieldInput {
                    ident: field, ty, ..
                },
            )| {
                let ty = named_type(ident, position, ty);
                (
                    quote!(#field: reader.read::<#ty>()?,),
                    quote!(writer.write::<#ty>(&self.#field);),
                )
            },
        )
        .unzip();
    (
        quote!(::core::result::Result::Ok(Self { #parent_read #(#reads)* })),
        quote!(#parent_write #(#writes)*),
    )
}

/// Each token's field in the tokens struct and its value: the fields', then
/// the relationships', then the parent's.
fn tokens(entity: &EntityInput) -> impl Iterator<Item = (TokenStream, TokenStream)> + '_ {
    let ident = &entity.ident;
    let fields = entity.fields.iter().enumerate().map(
        move |(
            position,
            FieldInput {
                ident: field,
                ty,
                name,
                ..
            },
        )| {
            let doc = format!(
                "The token of the `{}` field, of type {}.",
                field.unraw(),
                code_span(ty)
            );
            let ty = named_type(ident, position, ty);
            (
                quote!(#[doc = #doc] pub #field: ::parallax::Field<#ident, #ty>,),
                quote!(#field: ::parallax::Field::new(#name),),
            )
        },
    );
    let relationships = entity.header.relationships.iter().enumerate().map(
        move |(
            position,
            RelationshipInput {
                ident: relationship,
                target,
                name,
                ..
            },
        )| {
            let doc = format!(
                "The token of the `{}` relationship, targeting {}.",
                relationship.unraw(),
                code_span(target)
            );
            let target = named_type(ident, entity.fields.len() + position, target);
            (
                quote!(#[doc = #doc] pub #relationship: ::parallax::Related<#ident, #target>,),
                quote!(#relationship: ::parallax::Related::new(#name),),
            )
        },
    );
    let parent = entity.parent.iter().map(move |ParentInput { ident, ty }| {
        let doc = format!(
            "The field tokens of the parent field `{}`, of type {}.",
            ident.unraw(),
            code_span(ty)
        );
        let ty = parent_type(entity, ty);
        (
            quote!(#[doc = #doc] pub #ident: <#ty as ::parallax::Entity>::Fields,),
            quote!(#ident: <#ty as ::parallax::Entity>::FIELDS,),
        )
    });
    fields.chain(relationships).chain(parent)
}

/// The authored types the tokens struct names beside the parent's, in token
/// order: the fields', then the relationships' targets.
fn authored_types(entity: &EntityInput) -> impl Iterator<Item = &syn::Type> {
    let fields = entity.fields.iter().map(|field| &field.ty);
    let targets = entity
        .header
        .relationships
        .iter()
        .map(|relationship| &relationship.target);
    fields.chain(targets)
}

/// The parent's type, read through the entity's `Subtype` impl and reported
/// at the authored type.
fn parent_type(entity: &EntityInput, authored: &syn::Type) -> TokenStream {
    let ident = &entity.ident;
    quote_spanned!(authored.span()=> <#ident as ::parallax::__private::Subtype>::Parent)
}

/// The type at `position` of the struct `ident`, read through the struct's
/// implementation of its types trait. Its first and last tokens take the
/// authored type's, so the compiler reports it across the whole authored
/// type.
fn named_type(ident: &Ident, position: usize, authored: &syn::Type) -> TokenStream {
    let types = types_ident(ident);
    let position = Literal::usize_unsuffixed(position);
    let first = authored.span();
    let last = authored
        .to_token_stream()
        .into_iter()
        .last()
        .map_or(first, |token| token.span());
    let projection = quote_spanned!(first=> <#ident as #types<#position>>::);
    quote_spanned!(last=> #projection Type)
}

/// The trait naming each of a derived struct's authored types by its
/// position, implemented on the struct, where `Self` is the struct however
/// the type spells it. Every other context the derive generates names a
/// field's type through this trait rather than as authored: the tokens
/// struct, the field's evaluated facts and the declaration. The trait is
/// private to the struct's module, so a named type may be less visible than
/// the struct or be selected through a private trait.
fn named_types<'a>(
    ident: &Ident,
    authored: impl Iterator<Item = &'a syn::Type>,
) -> Option<TokenStream> {
    let types = types_ident(ident);
    let impls: Vec<TokenStream> = authored
        .enumerate()
        .map(|(position, ty)| {
            let position = Literal::usize_unsuffixed(position);
            quote! {
                #[automatically_derived]
                impl #types<#position> for #ident {
                    type Type = #ty;
                }
            }
        })
        .collect();
    (!impls.is_empty()).then(|| {
        quote! {
            #[doc(hidden)]
            trait #types<const POSITION: ::core::primitive::usize> {
                type Type;
            }

            #(#impls)*
        }
    })
}

fn types_ident(ident: &Ident) -> Ident {
    format_ident!("__{}Types", ident.unraw())
}

/// The type as a Markdown code span, in a fence that outruns any backticks in
/// the type. On stable the compiler gives no type's source beyond its first
/// token, so the span prints the type's tokens.
fn code_span(ty: &syn::Type) -> String {
    let spelling = spelling(ty);
    let backticks = spelling
        .split(|character| character != '`')
        .map(str::len)
        .max()
        .unwrap_or_default();
    let fence = "`".repeat(backticks + 1);
    let padding = if backticks == 0 { "" } else { " " };
    format!("{fence}{padding}{spelling}{padding}{fence}")
}

/// The type printed as Rust code on one line. The printer breaks a long type
/// across lines, and a line that begins with `>` or `#` would open a
/// Markdown block and end the code span, so each break and the indentation
/// after it become one space, as Markdown renders a line break in a code span.
fn spelling(ty: &syn::Type) -> String {
    let item: syn::File = syn::parse_quote!(type T = #ty;);
    let printed = prettyplease::unparse(&item);
    printed
        .trim_end()
        .strip_prefix("type T = ")
        .and_then(|item| item.strip_suffix(';'))
        .unwrap_or(&printed)
        .lines()
        .map(str::trim_start)
        .collect::<Vec<_>>()
        .join(" ")
}

/// The table and the root-owned policies the header declares.
fn policies(entity: &EntityInput) -> TokenStream {
    let header = &entity.header;
    let word = |word: &syn::Ident| {
        format_ident!("{}", variant_name(&word.to_string()), span = word.span())
    };
    let table = header
        .table
        .as_ref()
        .map(|table| quote!(.table(::core::option::Option::Some(#table))));
    let persistence = header.persistence.as_ref().map(word).map(|variant| {
        quote!(.persistence(::core::option::Option::Some(::parallax::PersistenceMode::#variant)))
    });
    let temporality = header.temporality.as_ref().map(word).map(|variant| {
        quote!(.temporality(::core::option::Option::Some(::parallax::Temporality::#variant)))
    });
    let storage = header.storage.as_ref().map(|column| {
        quote!(.storage(::core::option::Option::Some(::parallax::__private::document_storage(#column))))
    });
    quote!(#table #persistence #temporality #storage)
}

/// The struct's position in its family: a root by its strategy, a subtype by
/// its parent field.
fn inheritance(entity: &EntityInput) -> Option<TokenStream> {
    let header = &entity.header;
    let position = match (
        entity.parent.as_ref().map(|parent| &parent.ty),
        &header.strategy,
    ) {
        (Some(parent), _) if header.role.is_some() => {
            quote!(::parallax::__private::abstract_subtype::<#parent>())
        }
        (Some(parent), _) => {
            let tag_value = optional_text(header.tag_value.as_ref());
            quote!(::parallax::__private::concrete_subtype::<#parent>(#tag_value))
        }
        (None, Some(strategy)) => match &header.tag_column {
            Some(column) if strategy == "table_per_hierarchy" => {
                quote!(::parallax::__private::table_per_hierarchy(#column))
            }
            _ => quote!(::parallax::__private::table_per_concrete_subtype()),
        },
        (None, None) => return None,
    };
    Some(quote!(.inheritance(::core::option::Option::Some(#position))))
}

fn optional_text(text: Option<&syn::LitStr>) -> TokenStream {
    text.map_or_else(
        || quote!(::core::option::Option::None),
        |text| quote!(::core::option::Option::Some(#text)),
    )
}

/// The value object's declaration from its fields' members.
pub(crate) fn value_object(value_object: &ValueObjectInput) -> TokenStream {
    let ident = &value_object.ident;
    let (facts, members): (Vec<_>, Vec<_>) = value_object
        .fields
        .iter()
        .enumerate()
        .map(|(position, field)| {
            let fact = declared(
                &named_type(ident, position, &field.ty),
                field.numeric.as_ref(),
            );
            let name = &field.name;
            let member = quote!(::parallax::__private::value_object_member(#name, const { #fact }));
            (fact, member)
        })
        .unzip();
    let named_types = named_types(ident, value_object.fields.iter().map(|field| &field.ty));
    let facts = evaluated(&facts);
    quote! {
        #named_types

        #facts

        #[automatically_derived]
        impl ::parallax::ValueObject for #ident {
            fn declaration() -> ::parallax::__private::ValueObjectDeclaration {
                ::parallax::__private::value_object([#(#members),*])
            }
        }
    }
}

/// Evaluates each field's facts where the struct is declared, so a field
/// whose facts core refuses fails to compile whether or not anything calls
/// the declaration. A constant read only from a function body is not
/// evaluated by `cargo check`.
fn evaluated(facts: &[TokenStream]) -> Option<TokenStream> {
    (!facts.is_empty()).then(|| {
        quote! {
            const _: () = {
                #(let _ = #facts;)*
            };
        }
    })
}

/// What a field of type `ty` declares: the attribute its `numeric(..)`
/// states, or else whatever member its type declares on its own.
fn declared(ty: &TokenStream, numeric: Option<&NumericInput>) -> TokenStream {
    numeric.map_or_else(
        || quote!(::parallax::__private::declared::<#ty>()),
        |numeric| {
            let (precision, scale) = (numeric.precision, numeric.scale);
            quote! {
                ::parallax::__private::Declared::Attribute(
                    ::parallax::__private::numeric::<#ty>(#precision, #scale)
                )
            }
        },
    )
}

/// What the field of type `ty` declares on its own: a scalar attribute when
/// it carries a key only an attribute takes, and otherwise the member its
/// type declares. A numeric field without `numeric(..)`, or one its type
/// cannot hold, fails to compile, and so does a value object field with a
/// key only an attribute takes.
fn fact(field: &FieldInput, ty: &TokenStream) -> TokenStream {
    if !takes_attribute_keys(field) {
        return declared(ty, field.numeric.as_ref());
    }
    field.numeric.as_ref().map_or_else(
        || quote!(::parallax::__private::scalar::<#ty>()),
        |numeric| {
            let (precision, scale) = (numeric.precision, numeric.scale);
            quote!(::parallax::__private::numeric::<#ty>(#precision, #scale))
        },
    )
}

fn takes_attribute_keys(field: &FieldInput) -> bool {
    field.primary_key || field.read_only || field.max_length.is_some()
}

/// The member of the field of type `ty` from its `fact`: a value object
/// occurrence or a scalar attribute, whichever its type declares, or a scalar
/// attribute with the keys only an attribute takes.
fn member(field: &FieldInput, ty: &TokenStream, fact: &TokenStream) -> TokenStream {
    let name = &field.name;
    let column = optional_text(field.column.as_ref());
    if !takes_attribute_keys(field) {
        return quote!(::parallax::__private::member(#name, #column, #fact));
    }
    let primary_key = field.primary_key.then(|| {
        let generation = field.key_sequence.as_ref().map_or_else(
            || quote!(::parallax::PrimaryKeyGeneration::ApplicationAssigned),
            |sequence| key_sequence(ty, sequence),
        );
        quote!(.primary_key(::parallax::__private::key::<#ty>(#generation)))
    });
    let read_only = field
        .read_only
        .then(|| quote!(.read_only(::parallax::__private::read_only::<#ty>())));
    let max_length = field.max_length.map(
        |max_length| quote!(.max_length(::parallax::__private::max_length::<#ty>(#max_length))),
    );
    quote! {
        ::parallax::__private::DeclaredMember::Attribute(
            ::parallax::__private::attribute(#name, #column, #fact)
                #primary_key #read_only #max_length
        )
    }
}

fn key_sequence(ty: &TokenStream, sequence: &KeySequenceInput) -> TokenStream {
    let option = |value: Option<i64>| {
        value.map_or_else(
            || quote!(::core::option::Option::None),
            |value| quote!(::core::option::Option::Some(#value)),
        )
    };
    let name = &sequence.name;
    let batch_size = option(sequence.batch_size);
    let initial_value = option(sequence.initial_value);
    let increment_size = option(sequence.increment_size);
    quote! {
        ::parallax::__private::key_sequence::<#ty>(::parallax::KeySequence::new(
            #name, #batch_size, #initial_value, #increment_size,
        ))
    }
}

fn version(version: &VersionInput) -> TokenStream {
    let ty = &version.ty;
    let name = &version.name;
    let column = optional_text(version.column.as_ref());
    quote!(::parallax::__private::version::<#ty>(#name, #column))
}

fn index(index: &IndexInput) -> TokenStream {
    let name = &index.name;
    let members = &index.attributes;
    let unique = index.unique;
    quote! {
        ::parallax::__private::IndexDeclaration::new(
            #name,
            [#(<Self as ::parallax::Entity>::FIELDS.#members.name()),*],
            #unique,
        )
    }
}

/// The relationship's declaration. It reaches the target through the
/// relationship's own token, so the two cannot name different entities, and
/// reads every member it names through a struct's tokens, so a missing one
/// fails to compile and one of the wrong kind reaches formation.
fn relationship(relationship: &RelationshipInput) -> TokenStream {
    let RelationshipInput {
        ident,
        target,
        form,
        order_by,
        ..
    } = relationship;
    // Spanned at the target, so a target that is no entity is reported there.
    let span = target.span();
    let mut ident = ident.clone();
    ident.set_span(span);
    let token = quote_spanned!(span=> <Self as ::parallax::Entity>::FIELDS.#ident);
    let target_fields = quote_spanned!(span=> #token.target_fields());
    let declaration = match form {
        FormInput::Defining {
            cardinality,
            source,
            target_member,
            dependent,
        } => {
            let cardinality = format_ident!(
                "{}",
                variant_name(&cardinality.to_string()),
                span = cardinality.span()
            );
            quote_spanned! {span=>
                ::parallax::__private::defining(
                    &#token,
                    ::parallax::Cardinality::#cardinality,
                    <Self as ::parallax::Entity>::FIELDS.#source.name(),
                    #target_fields.#target_member.name(),
                    #dependent,
                )
            }
        }
        FormInput::Reverse { relationship } => quote_spanned! {span=>
            ::parallax::__private::reverse(
                &#token,
                #target_fields.#relationship.name(),
            )
        },
    };
    let order_by = (!order_by.is_empty()).then(|| {
        let terms = order_by.iter().map(|term| order(&target_fields, term));
        quote!(.order_by([#(#terms),*]))
    });
    quote!(#declaration #order_by)
}

/// An ordering term. An omitted modifier takes core's default.
fn order(target_fields: &TokenStream, term: &OrderInput) -> TokenStream {
    let member = &term.member;
    let stated = |stated: Option<&syn::Ident>, kind: TokenStream| {
        stated.map_or_else(
            || quote!(::core::default::Default::default()),
            |variant| quote!(#kind::#variant),
        )
    };
    let direction = stated(term.direction.as_ref(), quote!(::parallax::SortDirection));
    let nulls = stated(term.nulls.as_ref(), quote!(::parallax::NullPlacement));
    quote! {
        ::parallax::__private::OrderDeclaration::new(
            #target_fields.#member.name(),
            #direction,
            #nulls,
        )
    }
}
