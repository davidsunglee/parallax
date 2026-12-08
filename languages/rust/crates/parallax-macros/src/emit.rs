//! The items `#[derive(Entity)]` generates beside the struct.

use proc_macro2::{Group, Ident, Literal, TokenStream, TokenTree};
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
    let members = entity.fields.iter().map(|field| member(field, ident));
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
    let inherited_tokens = entity.parent.as_ref().map(|ParentInput { ident, ty }| {
        quote! {
            #[automatically_derived]
            impl ::core::ops::Deref for #fields_ident {
                type Target = <#ty as ::parallax::Entity>::Fields;

                fn deref(&self) -> &Self::Target {
                    &self.#ident
                }
            }
        }
    });
    let relationship_targets = relationship_targets(entity);
    let fields_doc = format!("The field tokens of [`{entity_name}`].");
    quote! {
        #[doc = #fields_doc]
        #vis struct #fields_ident {
            #(#token_types)*
        }

        #inherited_tokens

        #relationship_targets

        #[automatically_derived]
        impl ::parallax::Entity for #ident {
            type Fields = #fields_ident;
            const FIELDS: #fields_ident = #fields_ident {
                #(#token_values)*
            };
            const IDENTITY: ::parallax::EntityIdentity =
                ::parallax::EntityIdentity::new(#namespace, #entity_name);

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
        }
    }
}

/// Each token's field in the tokens struct and its value: the fields', then
/// the relationships', then the parent's.
fn tokens(entity: &EntityInput) -> impl Iterator<Item = (TokenStream, TokenStream)> + '_ {
    let ident = &entity.ident;
    let fields = entity.fields.iter().map(
        move |FieldInput {
                  ident: field,
                  ty,
                  name,
                  ..
              }| {
            let doc = format!("The token of the `{}` field.", field.unraw());
            (
                quote!(#[doc = #doc] pub #field: ::parallax::Field<#ident, #ty>,),
                quote!(#field: ::parallax::Field::new(#name),),
            )
        },
    );
    let targets = targets_ident(entity);
    let relationships = entity.header.relationships.iter().enumerate().map(
        move |(
            position,
            RelationshipInput {
                ident: relationship,
                name,
                ..
            },
        )| {
            let position = Literal::usize_unsuffixed(position);
            let doc = format!("The token of the `{}` relationship.", relationship.unraw());
            (
                quote!(#[doc = #doc] pub #relationship: ::parallax::Related<#ident, <#ident as #targets<#position>>::Target>,),
                quote!(#relationship: ::parallax::Related::new(#name),),
            )
        },
    );
    let parent = entity.parent.iter().map(|ParentInput { ident, ty }| {
        let doc = format!("The field tokens of the parent field `{}`.", ident.unraw());
        (
            quote!(#[doc = #doc] pub #ident: <#ty as ::parallax::Entity>::Fields,),
            quote!(#ident: <#ty as ::parallax::Entity>::FIELDS,),
        )
    });
    fields.chain(relationships).chain(parent)
}

/// The trait naming each relationship's target type by its position,
/// implemented on the entity, where `Self` is the entity however the type
/// spells it. It is private to the entity's module, so a target may be less
/// visible than the entity or be selected through a private trait.
fn relationship_targets(entity: &EntityInput) -> Option<TokenStream> {
    let relationships = &entity.header.relationships;
    (!relationships.is_empty()).then(|| {
        let ident = &entity.ident;
        let targets = targets_ident(entity);
        let impls = relationships
            .iter()
            .enumerate()
            .map(|(position, relationship)| {
                let position = Literal::usize_unsuffixed(position);
                let target = &relationship.target;
                quote! {
                    #[automatically_derived]
                    impl #targets<#position> for #ident {
                        type Target = #target;
                    }
                }
            });
        quote! {
            #[doc(hidden)]
            trait #targets<const POSITION: usize> {
                type Target;
            }

            #(#impls)*
        }
    })
}

fn targets_ident(entity: &EntityInput) -> syn::Ident {
    format_ident!("__{}Targets", entity.ident.unraw())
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
    let layout = header.layout.as_ref().map(|column| {
        quote!(.layout(::core::option::Option::Some(::parallax::__private::document_layout(#column))))
    });
    quote!(#table #persistence #temporality #layout)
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
    let members = value_object.fields.iter().map(|field| {
        let name = &field.name;
        let declared = declared(&self_spelled(&field.ty, ident), field.numeric.as_ref());
        quote! {
            ::parallax::__private::value_object_member(#name, {
                const __PARALLAX_DECLARED: ::parallax::__private::Declared = #declared;
                __PARALLAX_DECLARED
            })
        }
    });
    quote! {
        #[automatically_derived]
        impl ::parallax::ValueObject for #ident {
            fn declaration() -> ::parallax::__private::ValueObjectDeclaration {
                ::parallax::__private::value_object([#(#members),*])
            }
        }
    }
}

/// The field type `ty` with each `Self` spelled as the struct `ident`: the
/// constant that evaluates a field's facts is an item of its own, where
/// `Self` names nothing.
fn self_spelled(ty: &syn::Type, ident: &Ident) -> TokenStream {
    spelled_as(ty.to_token_stream(), ident)
}

fn spelled_as(tokens: TokenStream, ident: &Ident) -> TokenStream {
    tokens
        .into_iter()
        .map(|token| match token {
            TokenTree::Ident(word) if word == "Self" => {
                let mut spelled = ident.clone();
                spelled.set_span(word.span());
                TokenTree::Ident(spelled)
            }
            TokenTree::Group(group) => {
                let mut spelled = Group::new(group.delimiter(), spelled_as(group.stream(), ident));
                spelled.set_span(group.span());
                TokenTree::Group(spelled)
            }
            other => other,
        })
        .collect()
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

/// The field's member: a value object occurrence or a scalar attribute,
/// whichever its type declares. Its facts are a constant, so a numeric field
/// without `numeric(..)`, or one its type cannot hold, fails to compile. A
/// key only an attribute takes makes the field a scalar attribute, so on a
/// value object field it fails to compile.
fn member(field: &FieldInput, entity: &Ident) -> TokenStream {
    let ty = &self_spelled(&field.ty, entity);
    let name = &field.name;
    let column = optional_text(field.column.as_ref());
    let scalar_keys = field.primary_key || field.read_only || field.max_length.is_some();
    if !scalar_keys {
        let declared = declared(ty, field.numeric.as_ref());
        return quote! {
            ::parallax::__private::member(#name, #column, {
                const __PARALLAX_DECLARED: ::parallax::__private::Declared = #declared;
                __PARALLAX_DECLARED
            })
        };
    }
    let scalar = field.numeric.as_ref().map_or_else(
        || quote!(::parallax::__private::scalar::<#ty>()),
        |numeric| {
            let (precision, scale) = (numeric.precision, numeric.scale);
            quote!(::parallax::__private::numeric::<#ty>(#precision, #scale))
        },
    );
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
            ::parallax::__private::attribute(#name, #column, {
                const __PARALLAX_SCALAR: ::parallax::__private::ScalarAttribute = #scalar;
                __PARALLAX_SCALAR
            })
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
