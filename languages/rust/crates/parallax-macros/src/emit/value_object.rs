//! The items `#[derive(ValueObject)]` generates beside the struct.

use proc_macro2::TokenStream;
use quote::{ToTokens, quote};

use super::{declared, evaluated, named_type, named_types};
use crate::grammar::ValueObjectInput;

/// The value object's declaration from what its fields declare.
pub(crate) fn value_object(value_object: &ValueObjectInput) -> TokenStream {
    let ident = &value_object.ident;
    let (facts, fields): (Vec<_>, Vec<_>) = value_object
        .fields
        .iter()
        .enumerate()
        .map(|(position, field)| {
            let fact = declared(
                &named_type(ident, position, &field.ty),
                field.numeric.as_ref(),
            );
            let name = &field.name;
            let declared =
                quote!(::parallax::__private::value_object_field(#name, const { #fact }));
            (fact, declared)
        })
        .unzip();
    let named_types = named_types(
        ident,
        value_object
            .fields
            .iter()
            .map(|field| field.ty.to_token_stream()),
    );
    let facts = evaluated(&facts);
    quote! {
        #named_types

        #facts

        #[automatically_derived]
        impl ::parallax::ValueObject for #ident {
            fn declaration() -> ::parallax::__private::ValueObjectDeclaration {
                ::parallax::__private::value_object([#(#fields),*])
            }
        }
    }
}

#[cfg(test)]
mod tests;
