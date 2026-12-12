//! The items an entity's place in its inheritance family adds beside the
//! struct: whether a write names it, the key type it takes, and a subtype's
//! ancestry.

use proc_macro2::TokenStream;
use quote::quote;

use super::parent_type;
use crate::grammar::{EntityInput, ParentInput};

/// The entity's place in its family: its marker and, for a subtype, its
/// ancestry.
pub(super) fn family(entity: &EntityInput) -> TokenStream {
    let marker = marker(entity);
    let ancestry = ancestry(entity);
    quote! {
        #marker

        #ancestry
    }
}

/// The marker of whether a write names the entity: an abstract root or
/// abstract subtype is abstract, and every other entity concrete.
fn marker(entity: &EntityInput) -> TokenStream {
    let ident = &entity.ident;
    let abstract_position = match &entity.parent {
        Some(_) => entity.header.role.is_some(),
        None => entity.header.strategy.is_some(),
    };
    if abstract_position {
        quote! {
            #[automatically_derived]
            impl ::parallax::AbstractEntity for #ident {}
        }
    } else {
        quote! {
            #[automatically_derived]
            impl ::parallax::ConcreteEntity for #ident {}
        }
    }
}

/// The type of the entity's one key field: a subtype's parent's, and `()`
/// for an entity without a single key field.
pub(super) fn key(entity: &EntityInput) -> TokenStream {
    if let Some(ParentInput { ty, .. }) = &entity.parent {
        let parent = parent_type(entity, ty);
        return quote!(<#parent as ::parallax::Entity>::Key);
    }
    let keys: Vec<_> = entity
        .fields
        .iter()
        .filter(|field| field.primary_key)
        .collect();
    if let [key] = keys[..] {
        let ty = &key.ty;
        quote!(#ty)
    } else {
        quote!(())
    }
}

/// A subtype's ancestry: the struct dereferences to its parent field, is
/// each entity its parent is, and reads as a reference to each.
fn ancestry(entity: &EntityInput) -> Option<TokenStream> {
    let ident = &entity.ident;
    entity
        .parent
        .as_ref()
        .map(|ParentInput { ident: field, ty }| {
            let parent = parent_type(entity, ty);
            quote! {
                #[automatically_derived]
                impl ::core::ops::Deref for #ident {
                    type Target = #parent;

                    fn deref(&self) -> &Self::Target {
                        &self.#field
                    }
                }

                #[automatically_derived]
                impl ::core::ops::DerefMut for #ident {
                    fn deref_mut(&mut self) -> &mut Self::Target {
                        &mut self.#field
                    }
                }

                #[automatically_derived]
                impl<A: ::parallax::Entity> ::parallax::IsA<A> for #ident
                where
                    #parent: ::parallax::IsA<A>,
                {
                    fn upcast(&self) -> &A {
                        ::parallax::IsA::<A>::upcast(&self.#field)
                    }
                }

                #[automatically_derived]
                impl<A: ::parallax::Entity> ::core::convert::AsRef<A> for #ident
                where
                    #ident: ::parallax::IsA<A>,
                {
                    fn as_ref(&self) -> &A {
                        ::parallax::IsA::<A>::upcast(self)
                    }
                }
            }
        })
}
