//! The items `#[derive(ValueObject)]` generates beside the struct.

use proc_macro2::TokenStream;
use quote::{ToTokens, quote};

use super::{declared, evaluated, named_type, named_types};
use crate::grammar::ValueObjectInput;

/// The value object's declaration from what its fields declare, and its
/// decoder and encoder, which read and write its fields in declaration
/// order.
pub(crate) fn value_object(value_object: &ValueObjectInput) -> TokenStream {
    let ident = &value_object.ident;
    let types: Vec<_> = (0..value_object.fields.len())
        .zip(&value_object.fields)
        .map(|(position, field)| named_type(ident, position, &field.ty))
        .collect();
    let (facts, fields): (Vec<_>, Vec<_>) = value_object
        .fields
        .iter()
        .zip(&types)
        .map(|(field, ty)| {
            let fact = declared(ty, field.numeric.as_ref());
            let name = &field.name;
            let declared =
                quote!(::parallax::__private::value_object_field(#name, const { #fact }));
            (fact, declared)
        })
        .unzip();
    let idents: Vec<_> = value_object
        .fields
        .iter()
        .map(|field| &field.ident)
        .collect();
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
            const ATTRIBUTES: ::core::primitive::usize = 0 #(+ ::parallax::__private::attribute_count::<#types>())*;

            fn declaration() -> ::parallax::__private::ValueObjectDeclaration {
                ::parallax::__private::value_object([#(#fields),*])
            }

            fn decode(
                reader: &mut ::parallax::__private::DocumentReader,
            ) -> ::core::result::Result<
                Self,
                ::core::option::Option<::parallax::ConversionError>,
            > {
                ::core::result::Result::Ok(Self { #(#idents: reader.read::<#types>()?,)* })
            }

            fn encode(&self, writer: &mut ::parallax::__private::DocumentWriter) {
                #(writer.write::<#types>(&self.#idents);)*
            }
        }
    }
}

#[cfg(test)]
mod tests;
