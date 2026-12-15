//! The items `#[derive(Entity)]` generates beside the struct.

mod family;

use std::collections::BTreeSet;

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
    let entity_name = ident.unraw().to_string();
    let fields_ident = format_ident!("{entity_name}Fields");
    let paths_ident = format_ident!("{entity_name}Paths");
    let parameters = token_parameters(entity);
    let tokens = tokens(entity, &fields_ident, &paths_ident, &parameters);
    let fields_at = parameters.fields_at(&fields_ident);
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
    let relationships = declared_relationships(entity);
    let indices = (!entity.header.indices.is_empty()).then(|| {
        let indices = entity.header.indices.iter().map(index);
        quote!(.indices([#(#indices),*]))
    });
    let inheritance = inheritance(entity);
    let peers = peers(entity);
    let accessors = accessors(entity);
    let family = family::family(entity);
    let key = family::key(entity);
    let runtime_ancestry = family::runtime_ancestry(entity);
    let named_types = named_types(ident, authored_types(entity));
    let (decode, encode) = codec(entity);
    let framework_owned = framework_owned(entity);
    let key_generation = key_generation(entity);
    let draft_ident = format_ident!("{entity_name}Draft");
    let Draft {
        items: draft,
        encode: encode_draft,
    } = draft(entity, &draft_ident);
    quote! {
        #tokens

        #peers

        #accessors

        #family

        #draft

        #named_types

        #facts

        #[automatically_derived]
        impl ::parallax::Entity for #ident {
            type Fields<S> = #fields_ident<S>;
            #fields_at
            type Paths<S> = #paths_ident<S>;
            const FIELDS: Self::Fields<Self> =
                <Self::Fields<Self> as ::parallax::__private::Tokens>::SCOPE;
            const IDENTITY: ::parallax::EntityIdentity =
                ::parallax::EntityIdentity::new(#namespace, #entity_name);
            type Draft = #draft_ident;
            type FrameworkOwned = #framework_owned;
            type KeyGeneration = #key_generation;
            type Key = #key;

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

            #runtime_ancestry
        }
    }
}

/// The relationship declarations of `entity`'s header, each target named
/// through the struct's position after its fields.
fn declared_relationships(entity: &EntityInput) -> Option<TokenStream> {
    let ident = &entity.ident;
    (!entity.header.relationships.is_empty()).then(|| {
        let relationships =
            entity
                .header
                .relationships
                .iter()
                .enumerate()
                .map(|(position, relationship)| {
                    let target =
                        named_type(ident, entity.fields.len() + position, &relationship.target);
                    self::relationship(relationship, &target)
                });
        quote!(.relationships([#(#relationships),*]))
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

/// The framework-owned members a snapshot stores beside the struct: its
/// milestone's intervals where its header declares a temporality, else its
/// own header's version, or what a subtype's parent stores.
fn framework_owned(entity: &EntityInput) -> TokenStream {
    if let Some(ParentInput { ty, .. }) = &entity.parent {
        let parent = parent_type(entity, ty);
        return quote!(<#parent as ::parallax::Entity>::FrameworkOwned);
    }
    let temporality = entity.header.temporality.as_ref().map(ToString::to_string);
    match (temporality.as_deref(), &entity.header.version) {
        (Some("bitemporal"), _) => quote!(::parallax::__private::BitemporalIntervals),
        (Some("transaction_time"), _) => {
            quote!(::parallax::__private::TransactionTimeIntervals)
        }
        (_, Some(_)) => quote!(::parallax::__private::ExplicitVersion),
        (_, None) => quote!(::parallax::__private::UnversionedNontemporal),
    }
}

/// How the key is allocated: by the key sequence a key field declares, of
/// its type as authored, by the application, or as a subtype's parent
/// allocates it.
fn key_generation(entity: &EntityInput) -> TokenStream {
    if let Some(ParentInput { ty, .. }) = &entity.parent {
        let parent = parent_type(entity, ty);
        return quote!(<#parent as ::parallax::Entity>::KeyGeneration);
    }
    entity
        .fields
        .iter()
        .find(|field| field.primary_key && field.key_sequence.is_some())
        .map_or_else(
            || quote!(::parallax::__private::ApplicationAssigned),
            |key| {
                let ty = &key.ty;
                quote!(::parallax::__private::SequenceAllocated<#ty>)
            },
        )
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

/// The two token structs and their `Tokens` impls: the member tokens, whose
/// fields are the attributes' tokens, each relationship's, which a
/// declaration reads among the members, and the parent's member tokens; and
/// the relationship tokens. Both offer each relationship as a method, and a
/// subtype's dereference to its parent's.
fn tokens(
    entity: &EntityInput,
    fields_ident: &Ident,
    paths_ident: &Ident,
    parameters: &TokenParameters,
) -> TokenStream {
    let ident = &entity.ident;
    let vis = &entity.vis;
    let entity_name = ident.unraw().to_string();
    let position = parameters.position.as_ref();
    let path_field = family::path_field(entity);
    let members: Vec<Token> = member_tokens(entity, position)
        .into_iter()
        .chain(
            path_field
                .as_ref()
                .zip(position)
                .map(|(field, position)| family::path_token(field, position)),
        )
        .collect();
    let (declared, scope, under) = (
        members.iter().map(|token| &token.declared),
        members.iter().map(|token| &token.scope),
        members.iter().map(|token| &token.under),
    );
    let parent_paths = entity.parent.as_ref().map(|ParentInput { ty, .. }| {
        let parent = parent_type(entity, ty);
        quote!(<#parent as ::parallax::Entity>::Paths<S>)
    });
    let (paths_field, paths_scope, paths_under) = parent_paths.as_ref().map_or_else(
        || {
            (
                quote!(scope: ::core::marker::PhantomData<fn() -> S>,),
                quote!(scope: ::core::marker::PhantomData,),
                quote!(scope: ::core::marker::PhantomData,),
            )
        },
        |parent| {
            (
                quote!(parent: #parent,),
                quote!(parent: ::parallax::__private::Tokens::SCOPE,),
                quote!(parent: ::parallax::__private::Tokens::under(path),),
            )
        },
    );
    let inherited = inherited_tokens(entity, fields_ident, paths_ident, position);
    let relationships = relationship_methods(entity, fields_ident, paths_ident, parameters);
    let narrowing = path_field
        .as_ref()
        .zip(position)
        .and_then(|(field, position)| {
            family::narrowing_methods(entity, fields_ident, field, position)
        });
    let fields_doc = fields_doc(&entity_name, position);
    let fields_generics = parameters.fields_generics(ident);
    let fields_arguments = parameters.fields_arguments();
    let paths_doc = format!(
        "The relationship tokens of [`{entity_name}`], building predicates of the scope `S`."
    );
    quote! {
        #[doc = #fields_doc]
        #vis struct #fields_ident #fields_generics {
            #(#declared)*
        }

        #[doc = #paths_doc]
        #vis struct #paths_ident<S = #ident> {
            path: ::parallax::__private::TokenPath,
            #paths_field
        }

        #[automatically_derived]
        impl #fields_arguments ::parallax::__private::Tokens for #fields_ident #fields_arguments {
            const SCOPE: Self = Self {
                #(#scope)*
            };

            fn under(path: &::parallax::__private::TokenPath) -> Self {
                Self {
                    #(#under)*
                }
            }
        }

        #[automatically_derived]
        impl<S> ::parallax::__private::Tokens for #paths_ident<S> {
            const SCOPE: Self = Self {
                path: ::parallax::__private::TokenPath::SCOPE,
                #paths_scope
            };

            fn under(path: &::parallax::__private::TokenPath) -> Self {
                Self {
                    path: ::core::clone::Clone::clone(path),
                    #paths_under
                }
            }
        }

        #inherited

        #relationships

        #narrowing
    }
}

/// The member tokens struct's documentation, which names the position
/// `position` of a family member's tokens.
fn fields_doc(entity_name: &str, position: Option<&Ident>) -> String {
    let members = format!(
        "The member tokens of [`{entity_name}`], building predicates of the scope `S`: its \
         attributes as fields and its relationships as methods."
    );
    match position {
        None => members,
        Some(position) => format!(
            "{members} They stand at the position of `{position}`: `{entity_name}` itself, or \
             the subtype whose tokens embed these, which bounds the subtype a narrowing test \
             names."
        ),
    }
}

/// The member tokens struct's fields: the attributes' tokens, each
/// relationship's, which its method traverses, and the parent's member
/// tokens.
fn member_tokens(entity: &EntityInput, position: Option<&Ident>) -> Vec<Token> {
    let ident = &entity.ident;
    let attributes = entity.fields.iter().enumerate().map(
        |(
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
            Token {
                declared: quote!(#[doc = #doc] pub #field: ::parallax::Field<S, #ty>,),
                scope: quote!(#field: ::parallax::Field::new(#name),),
                under: quote!(#field: ::parallax::Field::under(path, #name),),
            }
        },
    );
    let relationships = entity.header.relationships.iter().map(
        |RelationshipInput {
             ident: relationship,
             name,
             ..
         }| Token {
            declared: quote!(#[doc(hidden)] pub #relationship: ::parallax::__private::RelationshipToken,),
            scope: quote!(#relationship: ::parallax::__private::RelationshipToken::new(#name),),
            under: quote!(#relationship: ::parallax::__private::RelationshipToken::under(path, #name),),
        },
    );
    let parent = entity.parent.as_ref().map(|ParentInput { ident: field, ty }| {
        let doc = format!(
            "The member tokens of the parent field `{}`, of type {}.",
            field.unraw(),
            code_span(ty)
        );
        let parent = parent_type(entity, ty);
        Token {
            declared: quote!(#[doc = #doc] pub #field: <#parent as ::parallax::Entity>::FieldsAt<S, #position>,),
            scope: quote!(#field: ::parallax::__private::Tokens::SCOPE,),
            under: quote!(#field: ::parallax::__private::Tokens::under(path),),
        }
    });
    attributes.chain(relationships).chain(parent).collect()
}

/// A subtype's parent, and the dereference of each of its token structs to
/// its parent's.
fn inherited_tokens(
    entity: &EntityInput,
    fields_ident: &Ident,
    paths_ident: &Ident,
    position: Option<&Ident>,
) -> Option<TokenStream> {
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
                impl<S, #position> ::core::ops::Deref for #fields_ident<S, #position> {
                    type Target = <#parent as ::parallax::Entity>::FieldsAt<S, #position>;

                    fn deref(&self) -> &Self::Target {
                        &self.#field
                    }
                }

                #[automatically_derived]
                impl<S> ::core::ops::Deref for #paths_ident<S> {
                    type Target = <#parent as ::parallax::Entity>::Paths<S>;

                    fn deref(&self) -> &Self::Target {
                        &self.parent
                    }
                }
            }
        })
}

/// The type parameters of the token structs' impls, named apart from
/// every relationship target as authored, which their signatures spell:
/// the scope, and for a family member the position its member tokens
/// stand at.
struct TokenParameters {
    scope: Ident,
    position: Option<Ident>,
}

impl TokenParameters {
    /// The member tokens struct's parameters as declared, each defaulting
    /// to the entity `ident`.
    fn fields_generics(&self, ident: &Ident) -> TokenStream {
        let position = self.position.as_slice();
        quote!(<S = #ident #(, #position = #ident)*>)
    }

    /// The member tokens struct's parameters, as an impl names them.
    fn fields_arguments(&self) -> TokenStream {
        let position = self.position.as_slice();
        quote!(<S #(, #position)*>)
    }

    /// The entity's member tokens at the position of a subtype `P`: a
    /// family member's stand there, and every other entity's ignore it.
    fn fields_at(&self, fields_ident: &Ident) -> TokenStream {
        if let Some(position) = &self.position {
            quote!(type FieldsAt<S, #position> = #fields_ident<S, #position>;)
        } else {
            quote!(type FieldsAt<S, P> = #fields_ident<S>;)
        }
    }
}

fn token_parameters(entity: &EntityInput) -> TokenParameters {
    let mut spelled = BTreeSet::new();
    for relationship in &entity.header.relationships {
        collect_idents(&target(relationship, &entity.ident), &mut spelled);
    }
    let spelled: Vec<String> = spelled.into_iter().collect();
    let scope = family::unspelled("S", &spelled).unwrap_or_else(|| unreachable!());
    let position = family::position_parameter(entity, &scope, &spelled);
    TokenParameters { scope, position }
}

/// Each relationship's method on both token structs, naming its target as
/// authored, as every generated signature does (see `named_types`).
fn relationship_methods(
    entity: &EntityInput,
    fields_ident: &Ident,
    paths_ident: &Ident,
    TokenParameters { scope, position }: &TokenParameters,
) -> Option<TokenStream> {
    let ident = &entity.ident;
    let (methods, delegations): (Vec<_>, Vec<_>) = entity
        .header
        .relationships
        .iter()
        .map(|relationship| relationship_method(relationship, &target(relationship, ident), scope))
        .unzip();
    let position = position.as_slice();
    (!methods.is_empty()).then(|| {
        quote! {
            #[automatically_derived]
            impl<#scope #(, #position)*> #fields_ident<#scope #(, #position)*> {
                #(#delegations)*
            }

            #[automatically_derived]
            impl<#scope> #paths_ident<#scope> {
                #(#methods)*
            }
        }
    })
}

fn collect_idents(tokens: &TokenStream, idents: &mut BTreeSet<String>) {
    for token in tokens.clone() {
        match token {
            TokenTree::Ident(ident) => {
                idents.insert(ident.unraw().to_string());
            }
            TokenTree::Group(group) => collect_idents(&group.stream(), idents),
            TokenTree::Punct(_) | TokenTree::Literal(_) => {}
        }
    }
}

/// The type of a relationship's token in the scope `scope`: a defining
/// relationship's takes its cardinality; a reverse one's takes its peer's
/// reverse, which the target's derive states.
fn token_type(
    relationship: &RelationshipInput,
    target: &TokenStream,
    scope: &TokenStream,
) -> TokenStream {
    match &relationship.form {
        FormInput::Defining { cardinality, .. } if cardinality == "one_to_many" => {
            quote!(::parallax::ToMany<#scope, #target>)
        }
        FormInput::Defining { .. } => quote!(::parallax::ToOne<#scope, #target>),
        // Spanned at the peer, so a peer the target lacks is reported there.
        FormInput::Reverse { relationship: peer } => {
            let key = peer.unraw().to_string();
            quote_spanned! {peer.span()=>
                <#target as ::parallax::__private::Peer<{ ::parallax::__private::peer_key(#key) }>>::Reverse<#scope>
            }
        }
    }
}

/// One member token: its field in the member tokens struct, and its value
/// in the scope's tokens and under a path.
struct Token {
    pub(super) declared: TokenStream,
    pub(super) scope: TokenStream,
    pub(super) under: TokenStream,
}

/// A relationship's method on the relationship tokens, and on the member
/// tokens, which traverses the relationship's member token.
fn relationship_method(
    relationship: &RelationshipInput,
    target: &TokenStream,
    scope: &Ident,
) -> (TokenStream, TokenStream) {
    let RelationshipInput { ident, name, .. } = relationship;
    let doc = format!(
        "The token of the `{}` relationship, reaching {}.",
        ident.unraw(),
        code_span(&relationship.target)
    );
    let token = token_type(relationship, target, &scope.to_token_stream());
    (
        quote! {
            #[doc = #doc]
            #[must_use]
            pub fn #ident(&self) -> #token {
                ::parallax::__private::Traversal::new(self.path.then(#name))
            }
        },
        quote! {
            #[doc = #doc]
            #[must_use]
            pub fn #ident(&self) -> #token {
                self.#ident.traverse()
            }
        },
    )
}

/// The accessor trait of the entity's nodes, one method for each of its
/// relationships, answering from the edges of the node's position as the
/// relationship's token type states: a to-many relationship's list, or a
/// to-one's target if it has one. Its signatures name each target as
/// authored (see `named_types` and `target`).
fn accessors(entity: &EntityInput) -> Option<TokenStream> {
    let ident = &entity.ident;
    let vis = &entity.vis;
    let entity_name = ident.unraw().to_string();
    let trait_ident = format_ident!("{entity_name}Relationships");
    let (signatures, bodies): (Vec<_>, Vec<_>) = entity
        .header
        .relationships
        .iter()
        .map(|relationship| {
            let target = target(relationship, ident);
            accessor(
                relationship,
                &token_type(relationship, &target, &quote!(#ident)),
            )
        })
        .unzip();
    (!signatures.is_empty()).then(|| {
        let doc = format!(
            "The relationship accessors of a [`Node`](::parallax::Node) of [`{entity_name}`]. \
             Each answers for what the node's read included at the path that reached the \
             node, and returns `Err(Unloaded)` for a relationship it did not include there."
        );
        quote! {
            #[doc = #doc]
            #vis trait #trait_ident {
                #(#signatures)*
            }

            #[automatically_derived]
            impl #trait_ident for ::parallax::Node<#ident> {
                #(#bodies)*
            }
        }
    })
}

/// The relationship's target as every generated item names it: as authored,
/// with each `Self`, a macro's arguments included, naming `entity`, the
/// struct being declared.
fn target(relationship: &RelationshipInput, entity: &Ident) -> TokenStream {
    unselfed(relationship.target.to_token_stream(), entity)
}

fn unselfed(tokens: TokenStream, entity: &Ident) -> TokenStream {
    tokens
        .into_iter()
        .map(|token| match token {
            TokenTree::Ident(ident) if ident == "Self" => {
                let mut named = entity.clone();
                named.set_span(ident.span());
                TokenTree::Ident(named)
            }
            TokenTree::Group(group) => {
                let mut unselfed = Group::new(group.delimiter(), unselfed(group.stream(), entity));
                unselfed.set_span(group.span());
                TokenTree::Group(unselfed)
            }
            other => other,
        })
        .collect()
}

/// One accessor's declaration in the trait and its definition for the
/// entity's node, answering as `token`, the relationship's token type,
/// loads. Both stay at the derive's span: at an authored span, a target
/// less visible than the trait would trip `private_interfaces`.
fn accessor(relationship: &RelationshipInput, token: &TokenStream) -> (TokenStream, TokenStream) {
    let RelationshipInput {
        ident: method,
        name,
        ..
    } = relationship;
    let doc = format!(
        "What the `{}` relationship reaches, of {}.\n\n# Errors\n\n\
         [`Unloaded`](::parallax::Unloaded) when the node's read did not include the \
         relationship at the path that reached the node.",
        method.unraw(),
        code_span(&relationship.target)
    );
    let returned = quote! {
        ::core::result::Result<
            <#token as ::parallax::__private::Accessed>::Loaded,
            ::parallax::Unloaded,
        >
    };
    (
        quote! {
            #[doc = #doc]
            fn #method(&self) -> #returned;
        },
        quote! {
            fn #method(&self) -> #returned {
                <#token as ::parallax::__private::Accessed>::load(self, #name)
            }
        },
    )
}

/// The token of the reverse of each member, by the key of its Rust name: a
/// defining relationship that reaches one entity from many is reversed by a
/// to-many token, and every other member by a to-one token, which formation
/// refuses for a member that is not a defining relationship.
fn peers(entity: &EntityInput) -> TokenStream {
    let ident = &entity.ident;
    let fields = entity.fields.iter().map(|field| (&field.ident, false));
    let relationships = entity.header.relationships.iter().map(|relationship| {
        let many = matches!(
            &relationship.form,
            FormInput::Defining { cardinality, .. } if cardinality == "many_to_one"
        );
        (&relationship.ident, many)
    });
    let impls = fields.chain(relationships).map(|(member, many)| {
        let key = member.unraw().to_string();
        let token = if many {
            quote!(::parallax::ToMany<S, Self>)
        } else {
            quote!(::parallax::ToOne<S, Self>)
        };
        quote! {
            #[automatically_derived]
            impl ::parallax::__private::Peer<{ ::parallax::__private::peer_key(#key) }> for #ident {
                type Reverse<S> = #token;
            }
        }
    });
    quote! {
        const _: () = {
            #(#impls)*
        };
    }
}

/// The authored types the tokens struct names beside the parent's, in token
/// order: the fields', then the relationships' targets.
fn authored_types(entity: &EntityInput) -> impl Iterator<Item = TokenStream> {
    let fields = entity.fields.iter().map(|field| field.ty.to_token_stream());
    let targets = entity
        .header
        .relationships
        .iter()
        .map(|relationship| target(relationship, &entity.ident));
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
/// the type spells it. The other contexts the derive generates name a
/// field's type through this trait rather than as authored: the tokens
/// struct's fields, the draft's, the field's evaluated facts and the
/// declaration. The trait is private to the struct's module, so a named type
/// may be less visible than the struct or be selected through a private
/// trait. A function signature names its types as authored instead: a call
/// from outside the struct's module is refused when the callee's signature
/// projects through the trait, which a field's normalized type does not.
fn named_types(ident: &Ident, authored: impl Iterator<Item = TokenStream>) -> Option<TokenStream> {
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

/// The relationship's declaration. It names the target by the type the
/// relationship's token reaches, and reads every member it names through a
/// struct's tokens, so a missing one fails to compile and one of the wrong
/// kind reaches formation.
fn relationship(relationship: &RelationshipInput, target: &TokenStream) -> TokenStream {
    let RelationshipInput {
        target: authored,
        name,
        form,
        order_by,
        ..
    } = relationship;
    // Spanned at the target, so a target that is no entity is reported there.
    let span = authored.span();
    let target_fields = quote_spanned!(span=> <#target as ::parallax::Entity>::FIELDS);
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
                ::parallax::__private::defining::<#target>(
                    #name,
                    ::parallax::Cardinality::#cardinality,
                    <Self as ::parallax::Entity>::FIELDS.#source.name(),
                    #target_fields.#target_member.name(),
                    #dependent,
                )
            }
        }
        FormInput::Reverse { relationship } => quote_spanned! {span=>
            ::parallax::__private::reverse::<#target>(
                #name,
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
