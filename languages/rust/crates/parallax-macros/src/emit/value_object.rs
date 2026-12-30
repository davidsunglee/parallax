//! The items `#[derive(ValueObject)]` generates beside the struct.

use proc_macro2::TokenStream;
use quote::{ToTokens, format_ident, quote};
use syn::ext::IdentExt;

use super::{code_span, declared, evaluated, named_type, named_types};
use crate::grammar::ValueObjectInput;

/// The value object's field tokens, its declaration from what its fields
/// declare, and its decoder and encoder, which read and write its fields in
/// declaration order.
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
    let fields_ident = format_ident!("{}Fields", ident.unraw());
    let tokens = tokens(value_object, &fields_ident, &types);
    quote! {
        #named_types

        #facts

        #[automatically_derived]
        impl ::parallax::ValueObject for #ident {
            type Fields<S> = #fields_ident<S>;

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

        #tokens
    }
}

/// The field tokens struct, one token per field, each reaching inside the
/// value object, and its `Tokens` impl.
fn tokens(
    value_object: &ValueObjectInput,
    fields_ident: &syn::Ident,
    types: &[TokenStream],
) -> TokenStream {
    let ValueObjectInput {
        vis, ident, fields, ..
    } = value_object;
    let doc = format!(
        "The field tokens of [`{}`], building predicates of the scope `S`.",
        ident.unraw()
    );
    let declared = fields.iter().zip(types).map(|(field, ty)| {
        let doc = format!(
            "The token of the `{}` field, of type {}.",
            field.ident.unraw(),
            code_span(&field.ty)
        );
        let field = &field.ident;
        quote!(#[doc = #doc] pub #field: ::parallax::Field<S, #ty, ::parallax::NestedField>,)
    });
    let (idents, names): (Vec<_>, Vec<_>) = fields
        .iter()
        .map(|field| (&field.ident, &field.name))
        .unzip();
    quote! {
        #[doc = #doc]
        #vis struct #fields_ident<S> {
            #(#declared)*
        }

        #[automatically_derived]
        impl<S> ::parallax::__private::Tokens for #fields_ident<S> {
            const SCOPE: Self = Self {
                #(#idents: ::parallax::Field::new(#names),)*
            };

            fn under(path: &::parallax::__private::TokenPath) -> Self {
                Self {
                    #(#idents: ::parallax::Field::under(path, #names),)*
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
