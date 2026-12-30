//! The items an entity's place in its inheritance family adds beside the
//! struct: whether a write names it, an abstract position's variants, the
//! key type it takes, and a subtype's ancestry.

use proc_macro2::TokenStream;
use quote::{format_ident, quote, quote_spanned};
use syn::ext::IdentExt;

use super::{Token, parent_type};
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

/// Whether the entity belongs to an inheritance family: its root or a
/// subtype.
fn in_family(entity: &EntityInput) -> bool {
    entity.parent.is_some() || entity.header.strategy.is_some()
}

/// The field tokens' field holding their own path, which a family
/// member's narrowing tests read: named apart from every attribute,
/// relationship and parent field the struct declares.
pub(super) fn path_field(entity: &EntityInput) -> Option<syn::Ident> {
    if !in_family(entity) {
        return None;
    }
    let declared: Vec<String> = entity
        .fields
        .iter()
        .map(|field| &field.ident)
        .chain(
            entity
                .header
                .relationships
                .iter()
                .map(|relationship| &relationship.ident),
        )
        .chain(entity.parent.iter().map(|parent| &parent.ident))
        .map(|ident| ident.unraw().to_string())
        .collect();
    unspelled("__path", &declared)
}

/// The type parameter of a family member's field tokens naming the
/// position they stand at, which their narrowing tests bound their subtype
/// by: named apart from the entity, the scope parameters and every name
/// `spelled` holds.
pub(super) fn position_parameter(
    entity: &EntityInput,
    scope: &syn::Ident,
    spelled: &[String],
) -> Option<syn::Ident> {
    if !in_family(entity) {
        return None;
    }
    let taken: Vec<String> = [
        entity.ident.unraw().to_string(),
        "S".to_owned(),
        scope.to_string(),
    ]
    .into_iter()
    .chain(spelled.iter().cloned())
    .collect();
    unspelled("P", &taken)
}

/// The first of `stem`, `stem1`, `stem2`, … that `taken` does not hold.
/// One of them always qualifies, as `taken` cannot hold all `taken.len() + 1`.
pub(super) fn unspelled(stem: &str, taken: &[String]) -> Option<syn::Ident> {
    std::iter::once(stem.to_owned())
        .chain((1..=taken.len()).map(|suffix| format!("{stem}{suffix}")))
        .find(|candidate| !taken.contains(candidate))
        .map(|name| format_ident!("{name}"))
}

/// The field tokens' path field `field`, standing at the position the
/// type parameter `position` names.
pub(super) fn path_token(field: &syn::Ident, position: &syn::Ident) -> Token {
    Token {
        declared: quote!(#field: ::parallax::__private::PositionPath<#position>,),
        scope: quote!(#field: ::parallax::__private::PositionPath::SCOPE,),
        under: quote!(#field: ::parallax::__private::PositionPath::under(path),),
    }
}

/// A family member's narrowing tests on its field tokens, which read
/// their path field `field`: that the entity at the position the type
/// parameter `position` names is one of its subtypes, or that entity
/// itself, and that a predicate holds of it as one. The subtype parameter
/// takes a name neither the entity's nor `position` spells, so it captures
/// nothing.
pub(super) fn narrowing_methods(
    entity: &EntityInput,
    fields_ident: &syn::Ident,
    field: &syn::Ident,
    position: &syn::Ident,
) -> Option<TokenStream> {
    let ident = &entity.ident;
    let entity_name = ident.unraw().to_string();
    let subtype = unspelled("T", &[entity_name.clone(), position.to_string()])?;
    let is_a_doc = format!(
        "The rows whose [`{entity_name}`] here is a `{subtype}`: `{position}`, the position \
         the tokens stand at, or one of its subtypes."
    );
    let is_a_where_doc = format!(
        "The rows whose [`{entity_name}`] here is a `{subtype}`, `{position}` or one of its \
         subtypes, of which the predicate `test` builds from its own scope holds."
    );
    Some(quote! {
        #[automatically_derived]
        impl<S, #position: ::parallax::Entity> #fields_ident<S, #position> {
            #[doc = #is_a_doc]
            #[must_use]
            pub fn is_a<#subtype: ::parallax::IsA<#position>>(&self) -> ::parallax::Predicate<S> {
                ::parallax::__private::is_a::<#subtype, #position, S>(&self.#field)
            }

            #[doc = #is_a_where_doc]
            #[must_use]
            pub fn is_a_where<#subtype: ::parallax::IsA<#position>>(
                &self,
                test: impl for<'s> ::core::ops::FnOnce(
                    &::parallax::RelationshipScope<'s, #subtype>,
                ) -> ::parallax::Predicate<::parallax::BoundScope<'s, #subtype>>,
            ) -> ::parallax::Predicate<S> {
                ::parallax::__private::is_a_where::<#subtype, #position, S>(&self.#field, test)
            }
        }
    })
}

/// The marker of whether a write names the entity: an abstract root or
/// abstract subtype is abstract, with the enum of the variants it lists,
/// and every other entity concrete, which a subtype's parent must list.
fn marker(entity: &EntityInput) -> TokenStream {
    let ident = &entity.ident;
    let abstract_position = match &entity.parent {
        Some(_) => entity.header.role.is_some(),
        None => entity.header.strategy.is_some(),
    };
    if abstract_position {
        return variants(entity);
    }
    let listed = entity.parent.as_ref().map(|ParentInput { ty, .. }| {
        let parent = parent_type(entity, ty);
        quote_spanned! {ident.span()=>
            const _: ::core::option::Option<::parallax::__private::VariantListed<#parent, #ident>> =
                ::core::option::Option::None;
        }
    });
    quote! {
        #[automatically_derived]
        impl ::parallax::ConcreteEntity for #ident {}

        #listed
    }
}

/// An abstract entity's marker: the enum of the concrete subtypes its
/// `variants(..)` lists, each holding a node of its struct, the proof that
/// each is a concrete subtype at or below it, and for an abstract subtype
/// that its parent lists each too.
fn variants(entity: &EntityInput) -> TokenStream {
    let ident = &entity.ident;
    let vis = &entity.vis;
    let variant_ident = format_ident!("{}Variant", ident.unraw());
    let listed = entity
        .header
        .variants
        .as_ref()
        .map_or(&[][..], |variants| &variants.variants[..]);
    let cases = listed.iter().map(|(name, path)| {
        quote! {
            #[doc = ::core::concat!("A [`", ::core::stringify!(#path), "`].")]
            #name(::parallax::Node<#path>)
        }
    });
    let narrowed = listed.iter().map(|(name, _)| {
        quote!(.or_else(|| ::parallax::Node::narrowed(node).map(#variant_ident::#name)))
    });
    let checks = listed.iter().map(|(_, path)| {
        let parent = entity.parent.as_ref().map(|ParentInput { ty, .. }| {
            let parent = parent_type(entity, ty);
            quote_spanned! {path_span(path)=>
                const _: ::core::option::Option<
                    ::parallax::__private::VariantListed<#parent, #path>,
                > = ::core::option::Option::None;
            }
        });
        quote_spanned! {path_span(path)=>
            const _: ::core::option::Option<::parallax::__private::VariantEntry<#ident, #path>> =
                ::core::option::Option::None;
            #parent
        }
    });
    let listed_paths = listed.iter().map(|(_, path)| path);
    quote! {
        /// The concrete subtype each object read through
        #[doc = ::core::concat!("[`", ::core::stringify!(#ident), "`]")]
        /// is, as a node of its own struct.
        #[derive(::core::clone::Clone, ::core::fmt::Debug)]
        #vis enum #variant_ident {
            #(#cases),*
        }

        #[automatically_derived]
        impl ::parallax::AbstractEntity for #ident {
            type Variant = #variant_ident;

            fn variant(node: &::parallax::Node<Self>) -> ::core::option::Option<#variant_ident> {
                ::core::option::Option::None #(#narrowed)*
            }
        }

        #(
            #[automatically_derived]
            impl ::parallax::__private::HasVariant<#listed_paths> for #ident {}
        )*

        #(#checks)*
    }
}

/// The span the compiler reports a refused variant at.
fn path_span(path: &syn::Path) -> proc_macro2::Span {
    syn::spanned::Spanned::span(path)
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

/// A subtype's parent struct, and its way to each ancestor's struct at
/// runtime: itself, or what its parent field reaches.
pub(super) fn runtime_ancestry(entity: &EntityInput) -> Option<TokenStream> {
    entity
        .parent
        .as_ref()
        .map(|ParentInput { ident: field, ty }| {
            let parent = parent_type(entity, ty);
            quote! {
                fn parent_type() -> ::core::option::Option<::parallax::__private::StructType> {
                    ::core::option::Option::Some(::parallax::__private::StructType::of::<#parent>())
                }

                fn as_ancestor(
                    &self,
                    ancestor: ::core::any::TypeId,
                ) -> ::core::option::Option<&dyn ::core::any::Any> {
                    if ancestor == ::core::any::TypeId::of::<Self>() {
                        ::core::option::Option::Some(self)
                    } else {
                        ::parallax::Entity::as_ancestor(&self.#field, ancestor)
                    }
                }
            }
        })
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
