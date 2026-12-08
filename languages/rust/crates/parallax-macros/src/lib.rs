//! The derive macros behind `parallax`, which re-exports them.

mod canonical_name;
mod emit;
mod grammar;

use proc_macro2::TokenStream;
use syn::DeriveInput;

use crate::grammar::{EntityInput, ValueObjectInput};

/// Declares an entity: the `Entity` implementation and the struct's field
/// tokens.
#[proc_macro_derive(Entity, attributes(parallax))]
pub fn derive_entity(input: proc_macro::TokenStream) -> proc_macro::TokenStream {
    entity(input.into()).into()
}

fn entity(input: TokenStream) -> TokenStream {
    syn::parse2::<DeriveInput>(input)
        .and_then(EntityInput::parse)
        .map_or_else(syn::Error::into_compile_error, |entity| {
            emit::entity(&entity)
        })
}

/// Declares a value object: a shape an entity's field, or another value
/// object's, holds in a structured column.
#[proc_macro_derive(ValueObject, attributes(parallax))]
pub fn derive_value_object(input: proc_macro::TokenStream) -> proc_macro::TokenStream {
    value_object(input.into()).into()
}

fn value_object(input: TokenStream) -> TokenStream {
    syn::parse2::<DeriveInput>(input)
        .and_then(ValueObjectInput::parse)
        .map_or_else(syn::Error::into_compile_error, |value_object| {
            emit::value_object(&value_object)
        })
}

#[cfg(test)]
mod tests;
