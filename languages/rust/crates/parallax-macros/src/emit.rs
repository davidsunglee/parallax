//! The items `#[derive(Entity)]` generates beside the struct.

use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::ext::IdentExt;

use crate::canonical_name::variant_name;
use crate::grammar::{EntityInput, FieldInput, IndexInput};

pub(crate) fn entity(entity: &EntityInput) -> TokenStream {
    let ident = &entity.ident;
    let vis = &entity.vis;
    let entity_name = ident.unraw().to_string();
    let fields_ident = format_ident!("{entity_name}Fields");
    let field_idents: Vec<_> = entity.fields.iter().map(|field| &field.ident).collect();
    let field_types: Vec<_> = entity.fields.iter().map(|field| &field.ty).collect();
    let field_names: Vec<_> = entity.fields.iter().map(|field| &field.name).collect();
    let namespace = entity.header.namespace.as_ref().map_or_else(
        || quote!(::core::option::Option::None),
        |namespace| quote!(::core::option::Option::Some(#namespace)),
    );
    let table = entity
        .header
        .table
        .as_ref()
        .map(|table| quote!(.table(::core::option::Option::Some(#table))));
    let persistence = entity.header.persistence.as_ref().map(|word| {
        let variant = format_ident!("{}", variant_name(&word.to_string()), span = word.span());
        quote!(.persistence(::core::option::Option::Some(::parallax::PersistenceMode::#variant)))
    });
    let attributes = entity.fields.iter().map(attribute);
    let indices = (!entity.header.indices.is_empty()).then(|| {
        let indices = entity.header.indices.iter().map(index);
        quote!(.indices([#(#indices),*]))
    });
    let fields_doc = format!("The field tokens of [`{entity_name}`].");
    quote! {
        #[doc = #fields_doc]
        #vis struct #fields_ident {
            #(pub #field_idents: ::parallax::Field<#ident, #field_types>,)*
        }

        #[automatically_derived]
        impl ::parallax::Entity for #ident {
            type Fields = #fields_ident;
            const FIELDS: #fields_ident = #fields_ident {
                #(#field_idents: ::parallax::Field::new(#field_names),)*
            };
            const IDENTITY: ::parallax::EntityIdentity =
                ::parallax::EntityIdentity::new(#namespace, #entity_name);

            fn declaration() -> ::parallax::__private::EntityDeclaration {
                ::parallax::__private::EntityDeclaration::new(<Self as ::parallax::Entity>::IDENTITY)
                    #table
                    #persistence
                    .attributes([#(#attributes),*])
                    #indices
            }
        }
    }
}

fn attribute(field: &FieldInput) -> TokenStream {
    let ty = &field.ty;
    let name = &field.name;
    let column = field
        .column
        .as_ref()
        .map(|column| quote!(.column(::core::option::Option::Some(#column))));
    let primary_key = field.primary_key.then(|| quote!(.primary_key(true)));
    let read_only = field.read_only.then(|| quote!(.read_only(true)));
    let max_length = field.max_length.map(
        |max_length| quote!(.max_length(::parallax::__private::max_length::<#ty>(#max_length))),
    );
    quote! {
        <#ty as ::parallax::FieldType>::attribute(#name)
            #column #primary_key #read_only #max_length
    }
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
