//! The items `#[derive(Entity)]` generates beside the struct.

use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::ext::IdentExt;

use crate::canonical_name::variant_name;
use crate::grammar::{
    EntityInput, FieldInput, IndexInput, KeySequenceInput, ParentInput, VersionInput,
};

pub(crate) fn entity(entity: &EntityInput) -> TokenStream {
    let ident = &entity.ident;
    let vis = &entity.vis;
    let entity_name = ident.unraw().to_string();
    let fields_ident = format_ident!("{entity_name}Fields");
    let field_idents: Vec<_> = entity.fields.iter().map(|field| &field.ident).collect();
    let field_types: Vec<_> = entity.fields.iter().map(|field| &field.ty).collect();
    let field_names: Vec<_> = entity.fields.iter().map(|field| &field.name).collect();
    let namespace = optional_text(entity.header.namespace.as_ref());
    let table = entity
        .header
        .table
        .as_ref()
        .map(|table| quote!(.table(::core::option::Option::Some(#table))));
    let persistence = entity.header.persistence.as_ref().map(|word| {
        let variant = format_ident!("{}", variant_name(&word.to_string()), span = word.span());
        quote!(.persistence(::core::option::Option::Some(::parallax::PersistenceMode::#variant)))
    });
    let temporality = entity.header.temporality.as_ref().map(|word| {
        let variant = format_ident!("{}", variant_name(&word.to_string()), span = word.span());
        quote!(.temporality(::core::option::Option::Some(::parallax::Temporality::#variant)))
    });
    let attributes = entity
        .fields
        .iter()
        .map(attribute)
        .chain(entity.header.version.as_ref().map(version));
    let indices = (!entity.header.indices.is_empty()).then(|| {
        let indices = entity.header.indices.iter().map(index);
        quote!(.indices([#(#indices),*]))
    });
    let inheritance = inheritance(entity);
    let parent_token = entity
        .parent
        .as_ref()
        .map(|ParentInput { ident, ty }| quote!(pub #ident: <#ty as ::parallax::Entity>::Fields,));
    let parent_tokens = entity
        .parent
        .as_ref()
        .map(|ParentInput { ident, ty }| quote!(#ident: <#ty as ::parallax::Entity>::FIELDS,));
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
    let fields_doc = format!("The field tokens of [`{entity_name}`].");
    quote! {
        #[doc = #fields_doc]
        #vis struct #fields_ident {
            #(pub #field_idents: ::parallax::Field<#ident, #field_types>,)*
            #parent_token
        }

        #inherited_tokens

        #[automatically_derived]
        impl ::parallax::Entity for #ident {
            type Fields = #fields_ident;
            const FIELDS: #fields_ident = #fields_ident {
                #(#field_idents: ::parallax::Field::new(#field_names),)*
                #parent_tokens
            };
            const IDENTITY: ::parallax::EntityIdentity =
                ::parallax::EntityIdentity::new(#namespace, #entity_name);

            fn declaration() -> ::parallax::__private::EntityDeclaration {
                ::parallax::__private::EntityDeclaration::new(<Self as ::parallax::Entity>::IDENTITY)
                    #table
                    #persistence
                    #temporality
                    .attributes([#(#attributes),*])
                    #indices
                    #inheritance
            }
        }
    }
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

/// The field's attribute. Its scalar facts are a constant, so a numeric field
/// without `numeric(..)`, or one its type cannot hold, fails to compile.
fn attribute(field: &FieldInput) -> TokenStream {
    let ty = &field.ty;
    let name = &field.name;
    let scalar = field.numeric.as_ref().map_or_else(
        || quote!(::parallax::__private::scalar::<#ty>()),
        |numeric| {
            let (precision, scale) = (numeric.precision, numeric.scale);
            quote!(::parallax::__private::numeric::<#ty>(#precision, #scale))
        },
    );
    let column = optional_text(field.column.as_ref());
    let primary_key = field.primary_key.then(|| {
        let generation = field.key_sequence.as_ref().map_or_else(
            || quote!(::parallax::PrimaryKeyGeneration::ApplicationAssigned),
            |sequence| key_sequence(ty, sequence),
        );
        quote!(.primary_key(::parallax::__private::key::<#ty>(#generation)))
    });
    let read_only = field.read_only.then(|| quote!(.read_only(true)));
    let max_length = field.max_length.map(
        |max_length| quote!(.max_length(::parallax::__private::max_length::<#ty>(#max_length))),
    );
    quote! {
        ::parallax::__private::attribute(#name, #column, {
            const SCALAR: ::parallax::__private::ScalarAttribute = #scalar;
            SCALAR
        })
            #primary_key #read_only #max_length
    }
}

fn key_sequence(ty: &syn::Type, sequence: &KeySequenceInput) -> TokenStream {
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
