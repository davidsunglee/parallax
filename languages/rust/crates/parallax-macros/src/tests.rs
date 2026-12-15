use quote::quote;

use super::{entity, value_object};

fn refusal(input: proc_macro2::TokenStream) -> String {
    let output = entity(input).to_string();
    assert!(output.starts_with(":: core :: compile_error !"), "{output}");
    output
}

/// The member tokens `Product` derives, and the reverse of each member.
fn product_fields() -> proc_macro2::TokenStream {
    quote! {
        #[doc = "The member tokens of [`Product`], building predicates of the scope `S`: its attributes as fields and its relationships as methods."]
        pub struct ProductFields<S = Product> {
            #[doc = "The token of the `id` field, of type `i64`."]
            pub id: ::parallax::Field<S, <Product as __ProductTypes<0>>::Type>,
            #[doc = "The token of the `sku` field, of type `String`."]
            pub sku: ::parallax::Field<S, <Product as __ProductTypes<1>>::Type>,
            #[doc = "The token of the `type` field, of type `String`."]
            pub r#type: ::parallax::Field<S, <Product as __ProductTypes<2>>::Type>,
        }

        #[doc = "The relationship tokens of [`Product`], building predicates of the scope `S`."]
        pub struct ProductPaths<S = Product> {
            path: ::parallax::__private::TokenPath,
            scope: ::core::marker::PhantomData<fn() -> S>,
        }

        #[automatically_derived]
        impl<S> ::parallax::__private::Tokens for ProductFields<S> {
            const SCOPE: Self = Self {
                id: ::parallax::Field::new("id"), sku: ::parallax::Field::new("stockCode"), r#type: ::parallax::Field::new("type"),
            };

            fn under(path: &::parallax::__private::TokenPath) -> Self {
                Self {
                    id: ::parallax::Field::under(path, "id"), sku: ::parallax::Field::under(path, "stockCode"), r#type: ::parallax::Field::under(path, "type"),
                }
            }
        }

        #[automatically_derived]
        impl<S> ::parallax::__private::Tokens for ProductPaths<S> {
            const SCOPE: Self = Self {
                path: ::parallax::__private::TokenPath::SCOPE,
                scope: ::core::marker::PhantomData,
            };

            fn under(path: &::parallax::__private::TokenPath) -> Self {
                Self {
                    path: ::core::clone::Clone::clone(path),
                    scope: ::core::marker::PhantomData,
                }
            }
        }


        const _: () = {

            #[automatically_derived]
            impl ::parallax::__private::Peer<{ ::parallax::__private::peer_key("id") }> for Product {
                type Reverse<S> = ::parallax::ToOne<S, Self>;
            }

            #[automatically_derived]
            impl ::parallax::__private::Peer<{ ::parallax::__private::peer_key("sku") }> for Product {
                type Reverse<S> = ::parallax::ToOne<S, Self>;
            }

            #[automatically_derived]
            impl ::parallax::__private::Peer<{ ::parallax::__private::peer_key("type") }> for Product {
                type Reverse<S> = ::parallax::ToOne<S, Self>;
            }

        };

    }
}

/// The member and relationship tokens `Order` derives, and the reverse of
/// each member.
fn order_fields() -> proc_macro2::TokenStream {
    quote! {
        #[doc = "The member tokens of [`Order`], building predicates of the scope `S`: its attributes as fields and its relationships as methods."]
        pub struct OrderFields<S = Order> {
            #[doc = "The token of the `id` field, of type `i64`."]
            pub id: ::parallax::Field<S, <Order as __OrderTypes<0>>::Type>,
            #[doc(hidden)]
            pub r#customer: ::parallax::__private::RelationshipToken,
            #[doc(hidden)]
            pub order_lines: ::parallax::__private::RelationshipToken,
        }

        #[doc = "The relationship tokens of [`Order`], building predicates of the scope `S`."]
        pub struct OrderPaths<S = Order> {
            path: ::parallax::__private::TokenPath,
            scope: ::core::marker::PhantomData<fn() -> S>,
        }

        #[automatically_derived]
        impl<S> ::parallax::__private::Tokens for OrderFields<S> {
            const SCOPE: Self = Self {
                id: ::parallax::Field::new("id"), r#customer: ::parallax::__private::RelationshipToken::new("buyer"), order_lines: ::parallax::__private::RelationshipToken::new("orderLines"),
            };

            fn under(path: &::parallax::__private::TokenPath) -> Self {
                Self {
                    id: ::parallax::Field::under(path, "id"), r#customer: ::parallax::__private::RelationshipToken::under(path, "buyer"), order_lines: ::parallax::__private::RelationshipToken::under(path, "orderLines"),
                }
            }
        }

        #[automatically_derived]
        impl<S> ::parallax::__private::Tokens for OrderPaths<S> {
            const SCOPE: Self = Self {
                path: ::parallax::__private::TokenPath::SCOPE,
                scope: ::core::marker::PhantomData,
            };

            fn under(path: &::parallax::__private::TokenPath) -> Self {
                Self {
                    path: ::core::clone::Clone::clone(path),
                    scope: ::core::marker::PhantomData,
                }
            }
        }

        #[automatically_derived]
        impl<S> OrderFields<S> {
            #[doc = "The token of the `customer` relationship, reaching `Customer`."]
            #[must_use]
            pub fn r#customer(&self) -> <Customer as ::parallax::__private::Peer<{ ::parallax::__private::peer_key("orders") }>>::Reverse<S> {
                self.r#customer.traverse()
            }
            #[doc = "The token of the `order_lines` relationship, reaching `Line`."]
            #[must_use]
            pub fn order_lines(&self) -> ::parallax::ToMany<S, Line> {
                self.order_lines.traverse()
            }
        }

        #[automatically_derived]
        impl<S> OrderPaths<S> {
            #[doc = "The token of the `customer` relationship, reaching `Customer`."]
            #[must_use]
            pub fn r#customer(&self) -> <Customer as ::parallax::__private::Peer<{ ::parallax::__private::peer_key("orders") }>>::Reverse<S> {
                ::parallax::__private::Traversal::new(self.path.then("buyer"))
            }
            #[doc = "The token of the `order_lines` relationship, reaching `Line`."]
            #[must_use]
            pub fn order_lines(&self) -> ::parallax::ToMany<S, Line> {
                ::parallax::__private::Traversal::new(self.path.then("orderLines"))
            }
        }

        const _: () = {

            #[automatically_derived]
            impl ::parallax::__private::Peer<{ ::parallax::__private::peer_key("id") }> for Order {
                type Reverse<S> = ::parallax::ToOne<S, Self>;
            }

            #[automatically_derived]
            impl ::parallax::__private::Peer<{ ::parallax::__private::peer_key("customer") }> for Order {
                type Reverse<S> = ::parallax::ToOne<S, Self>;
            }

            #[automatically_derived]
            impl ::parallax::__private::Peer<{ ::parallax::__private::peer_key("order_lines") }> for Order {
                type Reverse<S> = ::parallax::ToOne<S, Self>;
            }

        };

    }
}

/// The member and relationship tokens of a subtype, which dereference to
/// its parent's, and the reverse of each of its own members.
fn card_payment_fields() -> proc_macro2::TokenStream {
    quote! {
        #[doc = "The member tokens of [`CardPayment`], building predicates of the scope `S`: its attributes as fields and its relationships as methods. They stand at the position of `P`: `CardPayment` itself, or the subtype whose tokens embed these, which bounds the subtype a narrowing test names."]
        pub struct CardPaymentFields<S = CardPayment, P = CardPayment> {
            #[doc = "The token of the `last_four` field, of type `String`."]
            pub last_four: ::parallax::Field<S, <CardPayment as __CardPaymentTypes<0>>::Type>,
            #[doc = "The member tokens of the parent field `payment`, of type `Payment`."]
            pub payment: < <CardPayment as ::parallax::__private::Subtype>::Parent as ::parallax::Entity>::FieldsAt<S, P>,
            __path: ::parallax::__private::PositionPath<P>,
        }

        #[doc = "The relationship tokens of [`CardPayment`], building predicates of the scope `S`."]
        pub struct CardPaymentPaths<S = CardPayment> {
            path: ::parallax::__private::TokenPath,
            parent: < <CardPayment as ::parallax::__private::Subtype>::Parent as ::parallax::Entity>::Paths<S>,
        }

        #[automatically_derived]
        impl<S, P> ::parallax::__private::Tokens for CardPaymentFields<S, P> {
            const SCOPE: Self = Self {
                last_four: ::parallax::Field::new("lastFour"), payment: ::parallax::__private::Tokens::SCOPE,
                __path: ::parallax::__private::PositionPath::SCOPE,
            };

            fn under(path: &::parallax::__private::TokenPath) -> Self {
                Self {
                    last_four: ::parallax::Field::under(path, "lastFour"), payment: ::parallax::__private::Tokens::under(path),
                    __path: ::parallax::__private::PositionPath::under(path),
                }
            }
        }

        #[automatically_derived]
        impl<S> ::parallax::__private::Tokens for CardPaymentPaths<S> {
            const SCOPE: Self = Self {
                path: ::parallax::__private::TokenPath::SCOPE,
                parent: ::parallax::__private::Tokens::SCOPE,
            };

            fn under(path: &::parallax::__private::TokenPath) -> Self {
                Self {
                    path: ::core::clone::Clone::clone(path),
                    parent: ::parallax::__private::Tokens::under(path),
                }
            }
        }

        #[automatically_derived]
        impl ::parallax::__private::Subtype for CardPayment {
            type Parent = Payment;
        }

        #[automatically_derived]
        impl<S, P> ::core::ops::Deref for CardPaymentFields<S, P> {
            type Target = < <CardPayment as ::parallax::__private::Subtype>::Parent as ::parallax::Entity>::FieldsAt<S, P>;

            fn deref(&self) -> &Self::Target {
                &self.payment
            }
        }

        #[automatically_derived]
        impl<S> ::core::ops::Deref for CardPaymentPaths<S> {
            type Target = < <CardPayment as ::parallax::__private::Subtype>::Parent as ::parallax::Entity>::Paths<S>;

            fn deref(&self) -> &Self::Target {
                &self.parent
            }
        }

        #[automatically_derived]
        impl<S, P: ::parallax::Entity> CardPaymentFields<S, P> {
            #[doc = "The rows whose [`CardPayment`] here is a `T`: `P`, the position the tokens stand at, or one of its subtypes."]
            #[must_use]
            pub fn is_a<T: ::parallax::IsA<P>>(&self) -> ::parallax::Predicate<S> {
                ::parallax::__private::is_a::<T, P, S>(&self.__path)
            }

            #[doc = "The rows whose [`CardPayment`] here is a `T`, `P` or one of its subtypes, of which the predicate `test` builds from its own scope holds."]
            #[must_use]
            pub fn is_a_where<T: ::parallax::IsA<P>>(
                &self,
                test: impl for<'s> ::core::ops::FnOnce(&::parallax::Scope<'s, T>,) -> ::parallax::Predicate<::parallax::Bound<'s, T>>,
            ) -> ::parallax::Predicate<S> {
                ::parallax::__private::is_a_where::<T, P, S>(&self.__path, test)
            }
        }

        const _: () = {

            #[automatically_derived]
            impl ::parallax::__private::Peer<{ ::parallax::__private::peer_key("last_four") }> for CardPayment {
                type Reverse<S> = ::parallax::ToOne<S, Self>;
            }

        };

    }
}

/// The draft `Product` derives, and its `encode_draft`: the key and the
/// read-only field are passed over.
fn product_draft() -> (proc_macro2::TokenStream, proc_macro2::TokenStream) {
    (
        quote! {
            #[doc = "The editable fields of [`Product`], which an edit assigns."]
            #[derive(::core::default::Default)]
            pub struct ProductDraft {
                #[doc = "The assignment of the `type` field, of type `String`."]
                pub r#type: ::parallax::Assignment< <Product as __ProductTypes<2>>::Type>,
            }
        },
        quote! {
            fn encode_draft(draft: &Self::Draft, writer: &mut ::parallax::__private::MemberWriter<'_>,) {
                writer.skip();
                writer.skip();
                writer.assign::< <Product as __ProductTypes<2>>::Type>(&draft.r#type);
            }
        },
    )
}

/// The draft of an entity whose only field is its key, which reads no
/// field of the draft.
fn order_draft() -> (proc_macro2::TokenStream, proc_macro2::TokenStream) {
    (
        quote! {
            #[doc = "The editable fields of [`Order`], which an edit assigns."]
            #[derive(::core::default::Default)]
            pub struct OrderDraft {}
        },
        quote! {
            fn encode_draft(draft: &Self::Draft, writer: &mut ::parallax::__private::MemberWriter<'_>,) {
                let _ = draft;
                writer.skip();
            }
        },
    )
}

/// A subtype's ancestry beside the struct, and its parent struct and way to
/// each ancestor's struct at runtime.
fn card_payment_ancestry() -> (proc_macro2::TokenStream, proc_macro2::TokenStream) {
    let ancestry = quote! {
        #[automatically_derived]
        impl ::core::ops::Deref for CardPayment {
            type Target = <CardPayment as ::parallax::__private::Subtype>::Parent;

            fn deref(&self) -> &Self::Target {
                &self.payment
            }
        }

        #[automatically_derived]
        impl ::core::ops::DerefMut for CardPayment {
            fn deref_mut(&mut self) -> &mut Self::Target {
                &mut self.payment
            }
        }

        #[automatically_derived]
        impl<A: ::parallax::Entity> ::parallax::IsA<A> for CardPayment
        where
            <CardPayment as ::parallax::__private::Subtype>::Parent: ::parallax::IsA<A>,
        {
            fn upcast(&self) -> &A {
                ::parallax::IsA::<A>::upcast(&self.payment)
            }
        }

        #[automatically_derived]
        impl<A: ::parallax::Entity> ::core::convert::AsRef<A> for CardPayment
        where
            CardPayment: ::parallax::IsA<A>,
        {
            fn as_ref(&self) -> &A {
                ::parallax::IsA::<A>::upcast(self)
            }
        }
    };
    let runtime_ancestry = quote! {
        fn parent_type() -> ::core::option::Option<::parallax::__private::StructType> {
            ::core::option::Option::Some(::parallax::__private::StructType::of::< <CardPayment as ::parallax::__private::Subtype>::Parent>())
        }

        fn as_ancestor(
            &self,
            ancestor: ::core::any::TypeId,
        ) -> ::core::option::Option<&dyn ::core::any::Any> {
            if ancestor == ::core::any::TypeId::of::<Self>() {
                ::core::option::Option::Some(self)
            } else {
                ::parallax::Entity::as_ancestor(&self.payment, ancestor)
            }
        }
    };
    (ancestry, runtime_ancestry)
}

/// The draft of a subtype, which holds and dereferences to its parent's.
fn card_payment_draft() -> (proc_macro2::TokenStream, proc_macro2::TokenStream) {
    (
        quote! {
        #[doc = "The editable fields of [`CardPayment`], which an edit assigns."]
        #[derive(::core::default::Default)]
        pub struct CardPaymentDraft {
            #[doc = "The assignment of the `last_four` field, of type `String`."]
            pub last_four: ::parallax::Assignment< <CardPayment as __CardPaymentTypes<0>>::Type>,
            #[doc = "The draft of the parent field `payment`, of type `Payment`."]
            pub payment: < <CardPayment as ::parallax::__private::Subtype>::Parent as ::parallax::Entity>::Draft,
        }

        #[automatically_derived]
        impl ::core::ops::Deref for CardPaymentDraft {
            type Target = < <CardPayment as ::parallax::__private::Subtype>::Parent as ::parallax::Entity>::Draft;

            fn deref(&self) -> &Self::Target {
                &self.payment
            }
        }

        #[automatically_derived]
        impl ::core::ops::DerefMut for CardPaymentDraft {
            fn deref_mut(&mut self) -> &mut Self::Target {
                &mut self.payment
            }
        }

        },
        quote! {
            fn encode_draft(draft: &Self::Draft, writer: &mut ::parallax::__private::MemberWriter<'_>,) {
                < <CardPayment as ::parallax::__private::Subtype>::Parent as ::parallax::Entity>::encode_draft(&draft.payment, writer);
                writer.assign::< <CardPayment as __CardPaymentTypes<0>>::Type>(&draft.last_four);
            }
        },
    )
}

#[test]
fn a_plain_entity_expands_to_its_declaration_and_field_tokens() {
    let fields = product_fields();
    let (draft, encode_draft) = product_draft();
    let output = entity(quote! {
        #[parallax(namespace = "sales", table = "products", persistence = read_only)]
        #[parallax(index("products_sku", attributes(sku, r#type), unique))]
        pub struct Product {
            #[parallax(primary_key)]
            pub id: i64,
            #[parallax(name = "stockCode", column = "stock_cd", read_only, max_length = 20)]
            pub sku: String,
            pub r#type: String,
        }
    });
    let expected = quote! {
        #fields

        #[automatically_derived]
        impl ::parallax::ConcreteEntity for Product {}

        #draft

        #[doc(hidden)]
        trait __ProductTypes<const POSITION: ::core::primitive::usize> {
            type Type;
        }

        #[automatically_derived]
        impl __ProductTypes<0> for Product {
            type Type = i64;
        }

        #[automatically_derived]
        impl __ProductTypes<1> for Product {
            type Type = String;
        }

        #[automatically_derived]
        impl __ProductTypes<2> for Product {
            type Type = String;
        }

        const _: () = {
            let _ = ::parallax::__private::scalar::< <Product as __ProductTypes<0>>::Type>();
            let _ = ::parallax::__private::scalar::< <Product as __ProductTypes<1>>::Type>();
            let _ = ::parallax::__private::declared::< <Product as __ProductTypes<2>>::Type>();
        };

        #[automatically_derived]
        impl ::parallax::Entity for Product {
            type Fields<S> = ProductFields<S>;
            type FieldsAt<S, P> = ProductFields<S>;
            type Paths<S> = ProductPaths<S>;
            const FIELDS: Self::Fields<Self> =
                <Self::Fields<Self> as ::parallax::__private::Tokens>::SCOPE;
            const IDENTITY: ::parallax::EntityIdentity =
                ::parallax::EntityIdentity::new(::core::option::Option::Some("sales"), "Product");
            type Draft = ProductDraft;
            type FrameworkOwned = ::parallax::__private::UnversionedNontemporal;
            type KeyGeneration = ::parallax::__private::ApplicationAssigned;
            type Key = i64;

            fn declaration() -> ::parallax::__private::EntityDeclaration {
                ::parallax::__private::with_members(
                    ::parallax::__private::EntityDeclaration::new(<Self as ::parallax::Entity>::IDENTITY)
                        .table(::core::option::Option::Some("products"))
                        .persistence(::core::option::Option::Some(::parallax::PersistenceMode::ReadOnly)),
                    [
                        ::parallax::__private::DeclaredMember::Attribute(
                            ::parallax::__private::attribute(
                                "id",
                                ::core::option::Option::None,
                                const { ::parallax::__private::scalar::< <Product as __ProductTypes<0>>::Type>() }
                            )
                            .primary_key(::parallax::__private::key::< <Product as __ProductTypes<0>>::Type>(
                                ::parallax::PrimaryKeyGeneration::ApplicationAssigned
                            ))
                        ),
                        ::parallax::__private::DeclaredMember::Attribute(
                            ::parallax::__private::attribute(
                                "stockCode",
                                ::core::option::Option::Some("stock_cd"),
                                const { ::parallax::__private::scalar::< <Product as __ProductTypes<1>>::Type>() }
                            )
                            .read_only(::parallax::__private::read_only::< <Product as __ProductTypes<1>>::Type>())
                            .max_length(::parallax::__private::max_length::< <Product as __ProductTypes<1>>::Type>(20u32))
                        ),
                        ::parallax::__private::member(
                            "type",
                            ::core::option::Option::None,
                            const { ::parallax::__private::declared::< <Product as __ProductTypes<2>>::Type>() }
                        )
                    ],
                )
                    .indices([::parallax::__private::IndexDeclaration::new(
                        "products_sku",
                        [
                            <Self as ::parallax::Entity>::FIELDS.sku.name(),
                            <Self as ::parallax::Entity>::FIELDS.r#type.name()
                        ],
                        true,
                    )])
            }

            fn decode(reader: &mut ::parallax::__private::MemberReader<'_>,) -> ::core::result::Result<Self, ::parallax::Error> { ::core::result::Result::Ok(Self { id: reader.read::< <Product as __ProductTypes<0>>::Type>()?, sku: reader.read::< <Product as __ProductTypes<1>>::Type>()?, r#type: reader.read::< <Product as __ProductTypes<2>>::Type>()?, }) }
            fn encode(&self, writer: &mut ::parallax::__private::MemberWriter<'_>) { writer.write::< <Product as __ProductTypes<0>>::Type>(&self.id); writer.write::< <Product as __ProductTypes<1>>::Type>(&self.sku); writer.write::< <Product as __ProductTypes<2>>::Type>(&self.r#type); }
            #encode_draft
        }
    };
    assert_eq!(output.to_string(), expected.to_string());
}

#[test]
fn keys_versions_temporality_and_numerics_expand_to_their_declarations() {
    let output = entity(quote! {
        #[parallax(table = "orders", temporality = bitemporal)]
        #[parallax(optimistic_locking(row_version: i32, column = "ver", name = "rev"))]
        struct Order {
            #[parallax(primary_key, key_sequence("order_id", batch_size = 50, initial_value = -5, increment_size = 2))]
            id: i64,
            #[parallax(numeric(18, 2))]
            total: Decimal,
        }
    })
    .to_string();
    for expected in [
        quote!(.temporality(::core::option::Option::Some(::parallax::Temporality::Bitemporal))),
        quote!(.primary_key(::parallax::__private::key::< <Order as __OrderTypes<0>>::Type>(
            ::parallax::__private::key_sequence::< <Order as __OrderTypes<0>>::Type>(::parallax::KeySequence::new(
                "order_id",
                ::core::option::Option::Some(50i64),
                ::core::option::Option::Some(-5i64),
                ::core::option::Option::Some(2i64),
            ))
        ))),
        quote! {
            ::parallax::__private::numeric::< <Order as __OrderTypes<1>>::Type>(18u32, 2u32)
        },
        quote!(
            type KeyGeneration = ::parallax::__private::SequenceAllocated<i64>;
        ),
        quote!(::parallax::__private::version::<i32>(
            "rev",
            ::core::option::Option::Some("ver")
        )),
    ] {
        assert!(
            output.contains(&expected.to_string()),
            "{expected}\n{output}"
        );
    }
    let defaults = entity(quote! {
        #[parallax(table = "orders", optimistic_locking(version: i64))]
        struct Order {
            #[parallax(primary_key, key_sequence("order_id"))]
            id: i64,
        }
    })
    .to_string();
    assert!(
        defaults.contains(
            &quote!(::parallax::__private::version::<i64>(
                "version",
                ::core::option::Option::None
            ))
            .to_string()
        )
    );
    assert!(
        defaults.contains(
            &quote!(::parallax::KeySequence::new(
                "order_id",
                ::core::option::Option::None,
                ::core::option::Option::None,
                ::core::option::Option::None,
            ))
            .to_string()
        )
    );
}

#[test]
fn an_entity_without_one_key_field_takes_no_key_type() {
    let key = |input| {
        let output = entity(input).to_string();
        [
            quote!(
                type Key = i64;
            ),
            quote!(
                type Key = ();
            ),
        ]
        .map(|key| output.contains(&key.to_string()))
    };
    assert_eq!(
        key(quote! {
            #[parallax(table = "orders", optimistic_locking(version: i64))]
            struct Order {
                #[parallax(primary_key)]
                id: i64,
            }
        }),
        [true, false]
    );
    assert_eq!(
        key(quote! {
            #[parallax(table = "lines", optimistic_locking(version: i64))]
            struct Line {
                #[parallax(primary_key)]
                order: i64,
                #[parallax(primary_key)]
                position: i32,
            }
        }),
        [false, true]
    );
}

#[test]
fn an_abstract_root_or_subtype_is_abstract_and_every_other_entity_concrete() {
    let marker = |input| {
        let output = entity(input).to_string();
        ["AbstractEntity", "ConcreteEntity"].map(|marker| output.contains(marker))
    };
    assert_eq!(
        marker(quote! {
            #[parallax(table = "payments", strategy = table_per_hierarchy, tag(column = "kind"))]
            struct Payment {
                #[parallax(primary_key)]
                id: i64,
            }
        }),
        [true, false]
    );
    assert_eq!(
        marker(quote! {
            #[parallax(role = abstract_subtype)]
            struct OnlinePayment {
                #[parallax(parent)]
                payment: Payment,
            }
        }),
        [true, false]
    );
    assert_eq!(
        marker(quote! {
            #[parallax(tag_value = "card")]
            struct CardPayment {
                #[parallax(parent)]
                online: OnlinePayment,
            }
        }),
        [false, true]
    );
}

#[test]
fn an_entity_without_namespace_or_indices_declares_neither() {
    let output = entity(quote! {
        #[parallax(table = "tags")]
        struct Tag {
            #[parallax(primary_key)]
            id: i32,
        }
    })
    .to_string();
    assert!(output.contains(
        ":: parallax :: EntityIdentity :: new (:: core :: option :: Option :: None , \"Tag\")"
    ));
    assert!(!output.contains(". persistence ("));
    assert!(!output.contains(". temporality ("));
    assert!(!output.contains(". indices ("));
}

#[test]
fn a_raw_struct_name_declares_the_entity_without_its_marker() {
    let output = entity(quote! {
        #[parallax(table = "matches")]
        struct r#Match {
            #[parallax(primary_key)]
            id: i64,
        }
    })
    .to_string();
    assert!(output.contains("(:: core :: option :: Option :: None , \"Match\")"));
    assert!(output.contains("struct MatchFields"), "{output}");
}

#[test]
fn a_standalone_entity_without_a_table_is_a_compile_error() {
    assert!(
        refusal(quote!(
            struct Tag {
                id: i32,
            }
        ))
        .contains("declares its `table`")
    );
}

#[test]
fn only_a_struct_with_named_fields_is_an_entity() {
    for input in [
        quote!(
            enum Order {
                Placed,
            }
        ),
        quote!(
            struct Order(i64);
        ),
        quote!(
            struct Order;
        ),
    ] {
        assert!(refusal(input).contains("applies to a struct with named fields"));
    }
}

#[test]
fn malformed_input_is_a_compile_error() {
    assert!(
        refusal(quote!(
            fn order() {}
        ))
        .contains("compile_error")
    );
}

#[test]
fn unknown_or_repeated_keys_are_compile_errors() {
    let cases = [
        (
            quote!(
                #[parallax(tabel = "orders")]
                struct Order {
                    id: i64,
                }
            ),
            "unknown entity key",
        ),
        (
            quote!(
                #[parallax(table = "a")]
                #[parallax(table = "b")]
                struct Order {
                    id: i64,
                }
            ),
            "declared twice",
        ),
        (
            quote!(
                #[parallax(namespace = "a", namespace = "b")]
                struct Order {
                    id: i64,
                }
            ),
            "declared twice",
        ),
        (
            quote!(
                #[parallax(persistence = read_only, persistence = read_write)]
                struct Order {
                    id: i64,
                }
            ),
            "declared twice",
        ),
        (
            quote!(
                #[parallax(table = "t")]
                struct Order {
                    #[parallax(primary)]
                    id: i64,
                }
            ),
            "unknown field key",
        ),
        (
            quote!(
                #[parallax(table = "t")]
                struct Order {
                    #[parallax(max_length = 0)]
                    note: String,
                }
            ),
            "max_length is a count from 1 to 2147483647",
        ),
        (
            quote!(
                #[parallax(table = "t")]
                struct Order {
                    #[parallax(max_length = 5000000000)]
                    note: String,
                }
            ),
            "max_length is a count from 1 to 2147483647",
        ),
        (
            quote!(
                #[parallax(index("i", unique))]
                struct Order {
                    id: i64,
                }
            ),
            "names its members in `attributes(..)`",
        ),
        (
            quote!(
                #[parallax(index("i", attributes()))]
                struct Order {
                    id: i64,
                }
            ),
            "names at least one member",
        ),
        (
            quote!(
                #[parallax(index("i", attributes(id), sorted))]
                struct Order {
                    id: i64,
                }
            ),
            "unknown index key",
        ),
    ];
    for (input, message) in cases {
        assert!(refusal(input).contains(message), "{message}");
    }
}

#[test]
fn a_repeated_index_key_or_a_foreign_persistence_word_is_a_compile_error() {
    let cases = [
        (
            quote!(
                #[parallax(index("i", attributes(id), attributes(sku)))]
                struct Order {
                    id: i64,
                }
            ),
            "declared twice",
        ),
        (
            quote!(
                #[parallax(index("i", attributes(id), unique, unique))]
                struct Order {
                    id: i64,
                }
            ),
            "declared twice",
        ),
        (
            quote!(
                #[parallax(persistence = ReadWrite)]
                struct Order {
                    id: i64,
                }
            ),
            "`persistence` is `read_write` or `read_only`",
        ),
        (
            quote!(
                #[parallax(persistence = read__write)]
                struct Order {
                    id: i64,
                }
            ),
            "`persistence` is `read_write` or `read_only`",
        ),
    ];
    for (input, message) in cases {
        assert!(refusal(input).contains(message), "{message}");
    }
}

#[test]
fn a_repeated_field_key_is_a_compile_error() {
    for key in [
        quote!(primary_key, primary_key),
        quote!(read_only, read_only),
        quote!(name = "a", name = "b"),
        quote!(column = "a", column = "b"),
        quote!(max_length = 1, max_length = 2),
    ] {
        let output = refusal(quote! {
            #[parallax(table = "t")]
            struct Order {
                #[parallax(#key)]
                note: String,
            }
        });
        assert!(output.contains("declared twice"), "{key}");
    }
}

#[test]
fn a_name_the_descriptor_cannot_carry_is_a_compile_error() {
    let cases = [
        (
            quote!(#[parallax(table = "")]),
            quote!(),
            "this name is empty",
        ),
        (
            quote!(#[parallax(table = "t", index("", attributes(id)))]),
            quote!(),
            "`` is not an index name",
        ),
        (
            quote!(#[parallax(table = "t", index("By SKU", attributes(id)))]),
            quote!(),
            "`By SKU` is not an index name",
        ),
        (
            quote!(#[parallax(table = "t")]),
            quote!(#[parallax(column = "")]),
            "this name is empty",
        ),
        (
            quote!(#[parallax(table = "t")]),
            quote!(#[parallax(name = "")]),
            "`` is not a member name",
        ),
        (
            quote!(#[parallax(table = "t")]),
            quote!(#[parallax(name = "Id")]),
            "`Id` is not a member name",
        ),
    ];
    for (header, member, message) in cases {
        let output = refusal(quote! {
            #header
            struct Order {
                #member
                id: i64,
            }
        });
        assert!(output.contains(message), "{message}");
    }
    let output = refusal(quote! {
        #[parallax(table = "t")]
        struct Order {
            _id: i64,
        }
    });
    assert!(output.contains("`Id` is not a member name"), "{output}");
}

#[test]
fn colliding_canonical_names_are_a_compile_error() {
    let output = refusal(quote! {
        #[parallax(table = "customers")]
        struct Customer {
            display_name: String,
            #[parallax(name = "displayName")]
            shown_as: String,
        }
    });
    assert!(output.contains("another member already has the canonical name `displayName`"));
}

#[test]
fn a_max_length_beyond_the_largest_i32_is_a_compile_error() {
    let output = refusal(quote!(
        #[parallax(table = "t")]
        struct Order {
            #[parallax(max_length = 2147483648)]
            note: String,
        }
    ));
    assert!(
        output.contains("max_length is a count from 1 to 2147483647"),
        "{output}"
    );
}

#[test]
fn a_concrete_subtype_expands_to_its_parent_and_inherited_field_tokens() {
    let fields = card_payment_fields();
    let (draft, encode_draft) = card_payment_draft();
    let (ancestry, runtime_ancestry) = card_payment_ancestry();
    let output = entity(quote! {
        #[parallax(tag_value = "card")]
        pub struct CardPayment {
            #[parallax(parent)]
            pub payment: Payment,
            pub last_four: String,
        }
    });
    let expected = quote! {
        #fields

        #[automatically_derived]
        impl ::parallax::ConcreteEntity for CardPayment {}

        const _: ::core::option::Option<::parallax::__private::VariantListed<
            <CardPayment as ::parallax::__private::Subtype>::Parent,
            CardPayment
        >> = ::core::option::Option::None;

        #ancestry

        #draft

        #[doc(hidden)]
        trait __CardPaymentTypes<const POSITION: ::core::primitive::usize> {
            type Type;
        }

        #[automatically_derived]
        impl __CardPaymentTypes<0> for CardPayment {
            type Type = String;
        }


        const _: () = {
            let _ = ::parallax::__private::declared::< <CardPayment as __CardPaymentTypes<0>>::Type>();
        };

        #[automatically_derived]
        impl ::parallax::Entity for CardPayment {
            type Fields<S> = CardPaymentFields<S>;
            type FieldsAt<S, P> = CardPaymentFields<S, P>;
            type Paths<S> = CardPaymentPaths<S>;
            const FIELDS: Self::Fields<Self> =
                <Self::Fields<Self> as ::parallax::__private::Tokens>::SCOPE;
            const IDENTITY: ::parallax::EntityIdentity =
                ::parallax::EntityIdentity::new(::core::option::Option::None, "CardPayment");
            type Draft = CardPaymentDraft;
            type FrameworkOwned = < <CardPayment as ::parallax::__private::Subtype>::Parent as ::parallax::Entity>::FrameworkOwned;
            type KeyGeneration = < <CardPayment as ::parallax::__private::Subtype>::Parent as ::parallax::Entity>::KeyGeneration;
            type Key = < <CardPayment as ::parallax::__private::Subtype>::Parent as ::parallax::Entity>::Key;

            fn declaration() -> ::parallax::__private::EntityDeclaration {
                ::parallax::__private::with_members(
                    ::parallax::__private::EntityDeclaration::new(<Self as ::parallax::Entity>::IDENTITY),
                    [::parallax::__private::member(
                        "lastFour",
                        ::core::option::Option::None,
                        const { ::parallax::__private::declared::< <CardPayment as __CardPaymentTypes<0>>::Type>() }
                    )],
                )
                    .inheritance(::core::option::Option::Some(
                        ::parallax::__private::concrete_subtype::<Payment>(
                            ::core::option::Option::Some("card")
                        )
                    ))
            }

            fn decode(
                reader: &mut ::parallax::__private::MemberReader<'_>,
            ) -> ::core::result::Result<Self, ::parallax::Error> {
                ::core::result::Result::Ok(Self {
                    payment: < <CardPayment as ::parallax::__private::Subtype>::Parent as ::parallax::Entity>::decode(reader)?,
                    last_four: reader.read::< <CardPayment as __CardPaymentTypes<0>>::Type>()?,
                })
            }

            fn encode(&self, writer: &mut ::parallax::__private::MemberWriter<'_>) {
                ::parallax::Entity::encode(&self.payment, writer);
                writer.write::< <CardPayment as __CardPaymentTypes<0>>::Type>(&self.last_four);
            }

            #encode_draft

            #runtime_ancestry
        }
    };
    assert_eq!(output.to_string(), expected.to_string());
}

#[test]
fn each_family_position_declares_its_inheritance() {
    let position = |input| {
        let output = entity(input).to_string();
        let start = output.find(". inheritance (").expect(&output);
        output[start..].to_owned()
    };
    assert!(
        position(quote! {
            #[parallax(table = "payments", strategy = table_per_hierarchy, tag(column = "kind"))]
            struct Payment { #[parallax(primary_key)] id: i64 }
        })
        .contains(":: parallax :: __private :: table_per_hierarchy (\"kind\")")
    );
    assert!(
        position(quote! {
            #[parallax(strategy = table_per_concrete_subtype)]
            struct Payment { #[parallax(primary_key)] id: i64 }
        })
        .contains(":: parallax :: __private :: table_per_concrete_subtype ()")
    );
    assert!(
        position(quote! {
            #[parallax(role = abstract_subtype)]
            struct OnlinePayment { #[parallax(parent)] payment: Payment }
        })
        .contains(":: parallax :: __private :: abstract_subtype :: < Payment > ()")
    );
    assert!(
        position(quote! {
            struct CardPayment { #[parallax(parent)] payment: Payment }
        })
        .contains("concrete_subtype :: < Payment > (:: core :: option :: Option :: None)")
    );
}

#[test]
fn a_family_key_the_struct_s_role_does_not_take_is_a_compile_error() {
    for (input, message) in [
        (
            quote! {
                #[parallax(strategy = table_per_hierarchy)]
                struct CardPayment { #[parallax(parent)] payment: Payment }
            },
            "a subtype's strategy is its root's",
        ),
        (
            quote! {
                #[parallax(persistence = read_only)]
                struct CardPayment { #[parallax(parent)] payment: Payment }
            },
            "a subtype's Persistence Mode is its root's",
        ),
        (
            quote! {
                #[parallax(table = "t", role = abstract_subtype)]
                struct Payment { id: i64 }
            },
            "`role = abstract_subtype` declares a subtype",
        ),
        (
            quote! {
                #[parallax(strategy = table_per_concrete_subtype, tag(column = "kind"))]
                struct Payment { id: i64 }
            },
            "only a `table_per_hierarchy` root names a tag column",
        ),
        (
            quote! {
                #[parallax(table = "t", strategy = table_per_hierarchy)]
                struct Payment { id: i64 }
            },
            "names its tag column in",
        ),
        (
            quote! {
                #[parallax(role = abstract_subtype, tag_value = "a")]
                struct OnlinePayment { #[parallax(parent)] payment: Payment }
            },
            "declares a `tag_value`",
        ),
        (
            quote! {
                #[parallax(strategy = table_per_hierarchy, tag(column = "kind"))]
                struct Payment { id: i64 }
            },
            "declares the `table` its family shares",
        ),
        (
            quote! {
                #[parallax(table = "t", strategy = table_per_concrete_subtype)]
                struct Payment { id: i64 }
            },
            "owns no rows, so it declares no `table`",
        ),
        (
            quote! {
                #[parallax(table = "t", role = abstract_subtype)]
                struct OnlinePayment { #[parallax(parent)] payment: Payment }
            },
            "owns no rows, so it declares no `table`",
        ),
        (
            quote! {
                #[parallax(table = "things")]
                struct Thing {}
            },
            "a standalone entity declares at least one member",
        ),
    ] {
        assert!(refusal(input).contains(message), "{message}");
    }
}

#[test]
fn the_family_grammar_refuses_what_it_cannot_read() {
    for (input, message) in [
        (
            quote! {
                #[parallax(table = "t", strategy = table_per_table)]
                struct Payment { id: i64 }
            },
            "`strategy` is",
        ),
        (
            quote! {
                #[parallax(role = concrete_subtype)]
                struct CardPayment { #[parallax(parent)] payment: Payment }
            },
            "`role` is `abstract_subtype`",
        ),
        (
            quote! {
                #[parallax(table = "t", strategy = table_per_hierarchy, tag())]
                struct Payment { id: i64 }
            },
            "a tag names its column",
        ),
        (
            quote! {
                #[parallax(table = "t", strategy = table_per_hierarchy, tag(name = "kind"))]
                struct Payment { id: i64 }
            },
            "unknown tag key",
        ),
        (
            quote! {
                #[parallax(table = "t", strategy = table_per_hierarchy, tag(column = ""))]
                struct Payment { id: i64 }
            },
            "this name is empty",
        ),
        (
            quote! {
                #[parallax(tag_value = "")]
                struct CardPayment { #[parallax(parent)] payment: Payment }
            },
            "this name is empty",
        ),
        (
            quote! {
                #[parallax(table = "t", strategy = table_per_hierarchy, tag(column = "a", column = "b"))]
                struct Payment { id: i64 }
            },
            "a tag names only its column",
        ),
        (
            quote! {
                struct CardPayment { #[parallax(parent, read_only)] payment: Payment }
            },
            "the parent alone",
        ),
        (
            quote! {
                struct CardPayment { #[parallax(parent)] #[parallax(read_only)] payment: Payment }
            },
            "the parent alone",
        ),
        (
            quote! {
                struct CardPayment {
                    #[parallax(parent)] payment: Payment,
                    #[parallax(parent)] other: Payment,
                }
            },
            "names its one parent",
        ),
    ] {
        assert!(refusal(input).contains(message), "{message}");
    }
}

/// The accessor trait `Order`'s relationships expand to, its `customer`
/// reverse and its `order_lines`, and then its concrete marker.
fn order_accessors() -> proc_macro2::TokenStream {
    let customer = quote! {
        <Customer as ::parallax::__private::Peer<{ ::parallax::__private::peer_key("orders") }>>::Reverse<Order>
    };
    let lines = quote!(::parallax::ToMany<Order, Line>);
    quote! {
        #[doc = "The relationship accessors of a [`Node`](::parallax::Node) of [`Order`]. Each answers for what the node's read included at the path that reached the node, and returns `Err(Unloaded)` for a relationship it did not include there."]
        pub trait OrderRelationships {
            #[doc = "What the `customer` relationship reaches, of `Customer`.\n\n# Errors\n\n[`Unloaded`](::parallax::Unloaded) when the node's read did not include the relationship at the path that reached the node."]
            fn r#customer(&self) -> ::core::result::Result< <#customer as ::parallax::__private::Accessed>::Loaded, ::parallax::Unloaded,>;
            #[doc = "What the `order_lines` relationship reaches, of `Line`.\n\n# Errors\n\n[`Unloaded`](::parallax::Unloaded) when the node's read did not include the relationship at the path that reached the node."]
            fn order_lines(&self) -> ::core::result::Result< <#lines as ::parallax::__private::Accessed>::Loaded, ::parallax::Unloaded,>;
        }

        #[automatically_derived]
        impl OrderRelationships for ::parallax::Node<Order> {
            fn r#customer(&self) -> ::core::result::Result< <#customer as ::parallax::__private::Accessed>::Loaded, ::parallax::Unloaded,> {
                <#customer as ::parallax::__private::Accessed>::load(self, "buyer")
            }
            fn order_lines(&self) -> ::core::result::Result< <#lines as ::parallax::__private::Accessed>::Loaded, ::parallax::Unloaded,> {
                <#lines as ::parallax::__private::Accessed>::load(self, "orderLines")
            }
        }

        #[automatically_derived]
        impl ::parallax::ConcreteEntity for Order {}
    }
}

#[test]
fn relationships_and_a_storage_policy_expand_to_tokens_accessors_and_declarations() {
    let (fields, accessors) = (order_fields(), order_accessors());
    let (draft, encode_draft) = order_draft();
    let output = entity(quote! {
        #[parallax(table = "orders", storage(document(column = "body")))]
        #[parallax(reverse_of(r#customer: Customer.orders, name = "buyer", order_by(id)))]
        #[parallax(one_to_many(order_lines: Line, join(id = order_id), dependent, order_by(line_no.desc().nulls_first(), id.asc().nulls_last())))]
        pub struct Order {
            #[parallax(primary_key)]
            pub id: i64,
        }
    });
    let expected = quote! {
        #fields

        #accessors

        #draft

        #[doc(hidden)]
        trait __OrderTypes<const POSITION: ::core::primitive::usize> {
            type Type;
        }

        #[automatically_derived]
        impl __OrderTypes<0> for Order {
            type Type = i64;
        }

        #[automatically_derived]
        impl __OrderTypes<1> for Order {
            type Type = Customer;
        }

        #[automatically_derived]
        impl __OrderTypes<2> for Order {
            type Type = Line;
        }

        const _: () = {
            let _ = ::parallax::__private::scalar::< <Order as __OrderTypes<0>>::Type>();
        };

        #[automatically_derived]
        impl ::parallax::Entity for Order {
            type Fields<S> = OrderFields<S>;
            type FieldsAt<S, P> = OrderFields<S>;
            type Paths<S> = OrderPaths<S>;
            const FIELDS: Self::Fields<Self> =
                <Self::Fields<Self> as ::parallax::__private::Tokens>::SCOPE;
            const IDENTITY: ::parallax::EntityIdentity =
                ::parallax::EntityIdentity::new(::core::option::Option::None, "Order");
            type Draft = OrderDraft;
            type FrameworkOwned = ::parallax::__private::UnversionedNontemporal;
            type KeyGeneration = ::parallax::__private::ApplicationAssigned;
            type Key = i64;

            fn declaration() -> ::parallax::__private::EntityDeclaration {
                ::parallax::__private::with_members(
                    ::parallax::__private::EntityDeclaration::new(<Self as ::parallax::Entity>::IDENTITY)
                        .table(::core::option::Option::Some("orders"))
                        .storage(::core::option::Option::Some(::parallax::__private::document_storage("body"))),
                    [::parallax::__private::DeclaredMember::Attribute(
                        ::parallax::__private::attribute(
                            "id",
                            ::core::option::Option::None,
                            const { ::parallax::__private::scalar::< <Order as __OrderTypes<0>>::Type>() }
                        )
                        .primary_key(::parallax::__private::key::< <Order as __OrderTypes<0>>::Type>(
                            ::parallax::PrimaryKeyGeneration::ApplicationAssigned
                        ))
                    )],
                )
                    .relationships([
                        ::parallax::__private::reverse::< <Order as __OrderTypes<1>>::Type>(
                            "buyer",
                            < <Order as __OrderTypes<1>>::Type as ::parallax::Entity>::FIELDS.orders.name(),
                        )
                        .order_by([::parallax::__private::OrderDeclaration::new(
                            < <Order as __OrderTypes<1>>::Type as ::parallax::Entity>::FIELDS.id.name(),
                            ::core::default::Default::default(),
                            ::core::default::Default::default(),
                        )]),
                        ::parallax::__private::defining::< <Order as __OrderTypes<2>>::Type>(
                            "orderLines",
                            ::parallax::Cardinality::OneToMany,
                            <Self as ::parallax::Entity>::FIELDS.id.name(),
                            < <Order as __OrderTypes<2>>::Type as ::parallax::Entity>::FIELDS.order_id.name(),
                            true,
                        )
                        .order_by([
                            ::parallax::__private::OrderDeclaration::new(
                                < <Order as __OrderTypes<2>>::Type as ::parallax::Entity>::FIELDS.line_no.name(),
                                ::parallax::SortDirection::Descending,
                                ::parallax::NullPlacement::NullsFirst,
                            ),
                            ::parallax::__private::OrderDeclaration::new(
                                < <Order as __OrderTypes<2>>::Type as ::parallax::Entity>::FIELDS.id.name(),
                                ::parallax::SortDirection::Ascending,
                                ::parallax::NullPlacement::NullsLast,
                            )
                        ])
                    ])
            }

            fn decode(reader: &mut ::parallax::__private::MemberReader<'_>,) -> ::core::result::Result<Self, ::parallax::Error> { ::core::result::Result::Ok(Self { id: reader.read::< <Order as __OrderTypes<0>>::Type>()?, }) }
            fn encode(&self, writer: &mut ::parallax::__private::MemberWriter<'_>) { writer.write::< <Order as __OrderTypes<0>>::Type>(&self.id); }
            #encode_draft
        }
    };
    assert_eq!(output.to_string(), expected.to_string());
}

#[test]
fn self_in_a_target_names_the_entity_in_every_generated_item() {
    let output = entity(quote! {
        #[parallax(table = "desks")]
        #[parallax(many_to_one(neighbour: (Self), join(neighbour_id = id)))]
        #[parallax(many_to_one(occupant: seated!(Self), join(occupant_id = id)))]
        pub struct Desk {
            #[parallax(primary_key)]
            pub id: i64,
            pub neighbour_id: i64,
            pub occupant_id: i64,
        }
    })
    .to_string();
    for target in [quote!((Desk)), quote!(seated!(Desk))] {
        for generated in [
            quote!(type Type = #target;),
            quote!(-> ::parallax::ToOne<S, #target>),
            quote!(<::parallax::ToOne<Desk, #target> as ::parallax::__private::Accessed>::load),
        ] {
            let generated = generated.to_string();
            assert!(output.contains(&generated), "{generated}\n{output}");
        }
    }
    assert!(
        !output.contains(&quote!(seated!(Self)).to_string()),
        "{output}"
    );
}

#[test]
fn a_token_s_documentation_spells_its_authored_type() {
    let order = entity(quote! {
        #[parallax(table = "orders")]
        #[parallax(one_to_many(lines: crate::sales::Line, join(id = order_id)))]
        pub struct Order {
            #[parallax(primary_key)]
            pub id: i64,
            pub notes: Option<Vec<std::string::String>>,
            pub kind: <Self as Kinded>::Kind,
            pub quoted: text!("a`b"),
            pub limited: <Layout<{ NUMBER < <Standard as Limits>::MAX }> as FieldKind>::Ty,
            pub lookup: std::collections::HashMap<some::long::module::path::KeyType, another::long::module::path::Value<A, B>>,
        }
    })
    .to_string();
    let card_payment = entity(quote! {
        #[parallax(tag_value = "card")]
        pub struct CardPayment {
            #[parallax(parent)]
            pub payment: super::Payment,
        }
    })
    .to_string();
    for (output, expected) in [
        (
            &order,
            "The token of the `notes` field, of type `Option<Vec<std::string::String>>`.",
        ),
        (
            &order,
            "The token of the `kind` field, of type `<Self as Kinded>::Kind`.",
        ),
        (
            &order,
            "The token of the `quoted` field, of type `` text!(\"a`b\") ``.",
        ),
        (
            &order,
            "The token of the `limited` field, of type `<Layout<{ NUMBER < <Standard as Limits>::MAX }> as FieldKind>::Ty`.",
        ),
        (
            &order,
            "The token of the `lookup` field, of type `std::collections::HashMap< some::long::module::path::KeyType, another::long::module::path::Value<A, B>, >`.",
        ),
        (
            &order,
            "The token of the `lines` relationship, reaching `crate::sales::Line`.",
        ),
        (
            &card_payment,
            "The member tokens of the parent field `payment`, of type `super::Payment`.",
        ),
    ] {
        let doc = quote!(#[doc = #expected]).to_string();
        assert!(output.contains(&doc), "{doc}\n{output}");
    }
}

#[test]
fn a_member_path_expands_through_the_tokens_it_names() {
    let output = entity(quote! {
        #[parallax(table = "employees")]
        #[parallax(one_to_many(reports: Employee, join(id = staff.manager_id), order_by(staff.rank.desc(), id)))]
        pub struct Employee {
            #[parallax(primary_key)]
            pub id: i64,
        }
    })
    .to_string();
    for expected in [
        quote! {
            < <Employee as __EmployeeTypes<1>>::Type as ::parallax::Entity>::FIELDS.staff.manager_id.name()
        },
        quote! {
            ::parallax::__private::OrderDeclaration::new(
                < <Employee as __EmployeeTypes<1>>::Type as ::parallax::Entity>::FIELDS.staff.rank.name(),
                ::parallax::SortDirection::Descending,
                ::core::default::Default::default(),
            )
        },
    ] {
        assert!(
            output.contains(&expected.to_string()),
            "{expected}: {output}"
        );
    }
}

#[test]
fn the_relationship_grammar_refuses_what_it_cannot_read() {
    for (group, message) in [
        (
            quote!(one_to_many(orders: Order, join(type = a))),
            "expected identifier, found keyword `type`",
        ),
        (
            quote!(one_to_many(orders: Order)),
            "names its `join(a = b)`",
        ),
        (
            quote!(one_to_many(orders: Order, join(id = a), cascade)),
            "unknown relationship key",
        ),
        (
            quote!(reverse_of(customer: Customer.orders, join(id = id))),
            "are its defining peer's",
        ),
        (
            quote!(reverse_of(customer: Customer.orders, dependent)),
            "are its defining peer's",
        ),
        (
            quote!(one_to_many(orders: Order, join(id = a), join(id = b))),
            "this key is declared twice",
        ),
        (
            quote!(one_to_many(orders: Order, join(id = a), dependent, dependent)),
            "this key is declared twice",
        ),
        (
            quote!(one_to_many(orders: Order, join(id = a), order_by(id), order_by(id))),
            "this key is declared twice",
        ),
        (
            quote!(one_to_many(orders: Order, join(id = a), name = "a", name = "b")),
            "this key is declared twice",
        ),
        (
            quote!(one_to_many(orders: Order, join(id = a, b = c))),
            "a join pairs one field with one field",
        ),
        (
            quote!(one_to_many(orders: Order, join(id = a), order_by())),
            "an ordering names at least one field",
        ),
        (
            quote!(one_to_many(orders: Order, join(id = a), order_by(id.asc().desc()))),
            "already states this modifier's choice",
        ),
        (
            quote!(one_to_many(orders: Order, join(id = a), order_by(id.nulls_last().nulls_first()))),
            "already states this modifier's choice",
        ),
        (
            quote!(one_to_many(orders: Order, join(id = a), order_by(id.descending()))),
            "an ordering modifier is",
        ),
        (
            quote!(one_to_many(orders: Order, join(id = a), order_by(id.desc(true)))),
            "an ordering modifier takes no argument",
        ),
    ] {
        let output = refusal(quote! {
            #[parallax(table = "t", #group)]
            struct Customer { id: i64 }
        });
        assert!(output.contains(message), "{message}: {output}");
    }
}

#[test]
fn a_reserved_or_colliding_relationship_name_is_a_compile_error() {
    for (input, message) in [
        (
            quote! {
                #[parallax(table = "t", one_to_many(version: Order, join(id = a)))]
                struct Customer { id: i64 }
            },
            "`version` is a method every node handle has",
        ),
        (
            quote! {
                #[parallax(table = "t", many_to_one(r#any: Order, join(id = a)))]
                struct Customer { id: i64 }
            },
            "`any` is a method of a relationship's token",
        ),
        (
            quote! {
                #[parallax(table = "t", one_to_many(orders: Order, name = "Orders", join(id = a)))]
                struct Customer { id: i64 }
            },
            "`Orders` is not a member name",
        ),
        (
            quote! {
                #[parallax(table = "t", one_to_many(orders: Order, join(id = a)))]
                struct Customer { id: i64, orders: i64 }
            },
            "another member already has the canonical name `orders`",
        ),
        (
            quote! {
                #[parallax(table = "t", one_to_many(orders: Order, name = "purchases", join(id = a)))]
                struct Customer { id: i64, #[parallax(name = "orderCount")] orders: i64 }
            },
            "another member is already declared as `orders`",
        ),
        (
            quote! {
                #[parallax(one_to_many(account: Order, name = "orders", join(id = a)))]
                struct Customer { #[parallax(parent)] account: Account }
            },
            "another member is already declared as `account`",
        ),
    ] {
        let output = refusal(input);
        assert!(output.contains(message), "{message}: {output}");
    }
}

#[test]
fn the_storage_grammar_refuses_what_it_cannot_read() {
    for (input, message) in [
        (
            quote!(storage(columns)),
            "columns, the default, has no spelling",
        ),
        (quote!(storage(document())), "names its column in"),
        (
            quote!(storage(document(name = "body"))),
            "names only its column",
        ),
        (
            quote!(storage(document(column = "body", column = "doc"))),
            "names only its column",
        ),
        (quote!(storage(document(column = ""))), "this name is empty"),
        (
            quote!(storage(document(column = "body"), document(column = "doc"))),
            "a storage policy is one document",
        ),
        (
            quote!(
                storage(document(column = "a")),
                storage(document(column = "b"))
            ),
            "this key is declared twice",
        ),
    ] {
        let output = refusal(quote! {
            #[parallax(table = "t", #input)]
            struct Note { id: i64 }
        });
        assert!(output.contains(message), "{message}: {output}");
    }
}

fn value_object_refusal(input: proc_macro2::TokenStream) -> String {
    let output = value_object(input).to_string();
    assert!(output.starts_with(":: core :: compile_error !"), "{output}");
    output
}

#[test]
fn a_value_object_expands_to_its_members_declaration() {
    let output = value_object(quote! {
        pub struct Address {
            pub street: String,
            #[parallax(name = "postCode")]
            pub zip: Option<String>,
            #[parallax(numeric(9, 6))]
            pub latitude: Decimal,
            pub geo: Option<GeoPoint>,
        }
    });
    let expected = quote! {
        #[doc(hidden)]
        trait __AddressTypes<const POSITION: ::core::primitive::usize> {
            type Type;
        }

        #[automatically_derived]
        impl __AddressTypes<0> for Address {
            type Type = String;
        }

        #[automatically_derived]
        impl __AddressTypes<1> for Address {
            type Type = Option<String>;
        }

        #[automatically_derived]
        impl __AddressTypes<2> for Address {
            type Type = Decimal;
        }

        #[automatically_derived]
        impl __AddressTypes<3> for Address {
            type Type = Option<GeoPoint>;
        }

        const _: () = {
            let _ = ::parallax::__private::declared::< <Address as __AddressTypes<0>>::Type>();
            let _ = ::parallax::__private::declared::< <Address as __AddressTypes<1>>::Type>();
            let _ = ::parallax::__private::Declared::Attribute(
                ::parallax::__private::numeric::< <Address as __AddressTypes<2>>::Type>(9u32, 6u32)
            );
            let _ = ::parallax::__private::declared::< <Address as __AddressTypes<3>>::Type>();
        };

        #[automatically_derived]
        impl ::parallax::ValueObject for Address {
            fn declaration() -> ::parallax::__private::ValueObjectDeclaration {
                ::parallax::__private::value_object([
                    ::parallax::__private::value_object_member(
                        "street",
                        const { ::parallax::__private::declared::< <Address as __AddressTypes<0>>::Type>() }
                    ),
                    ::parallax::__private::value_object_member(
                        "postCode",
                        const { ::parallax::__private::declared::< <Address as __AddressTypes<1>>::Type>() }
                    ),
                    ::parallax::__private::value_object_member(
                        "latitude",
                        const { ::parallax::__private::Declared::Attribute(
                            ::parallax::__private::numeric::< <Address as __AddressTypes<2>>::Type>(9u32, 6u32)
                        ) }
                    ),
                    ::parallax::__private::value_object_member(
                        "geo",
                        const { ::parallax::__private::declared::< <Address as __AddressTypes<3>>::Type>() }
                    )
                ])
            }
        }
    };
    assert_eq!(output.to_string(), expected.to_string());
}

#[test]
fn an_entity_field_without_scalar_keys_declares_whatever_member_its_type_does() {
    let output = entity(quote! {
        #[parallax(table = "customers")]
        pub struct Customer {
            #[parallax(primary_key)]
            pub id: i64,
            #[parallax(column = "phones_doc")]
            pub phones: Vec<Phone>,
        }
    });
    for expected in [
        quote! {
            let _ = ::parallax::__private::declared::< <Customer as __CustomerTypes<1>>::Type>();
        },
        quote! {
            ::parallax::__private::member(
                "phones",
                ::core::option::Option::Some("phones_doc"),
                const { ::parallax::__private::declared::< <Customer as __CustomerTypes<1>>::Type>() }
            )
        },
    ] {
        assert!(
            output.to_string().contains(&expected.to_string()),
            "{expected}\n{output}"
        );
    }
}

#[test]
fn a_numeric_field_with_a_scalar_key_declares_its_attribute_directly() {
    let output = entity(quote! {
        #[parallax(table = "invoices")]
        pub struct Invoice {
            #[parallax(primary_key)]
            pub id: i64,
            #[parallax(numeric(18, 2), read_only)]
            pub total: Decimal,
        }
    });
    for expected in [
        quote! {
            let _ = ::parallax::__private::numeric::< <Invoice as __InvoiceTypes<1>>::Type>(18u32, 2u32);
        },
        quote! {
            ::parallax::__private::DeclaredMember::Attribute(
                ::parallax::__private::attribute(
                    "total",
                    ::core::option::Option::None,
                    const { ::parallax::__private::numeric::< <Invoice as __InvoiceTypes<1>>::Type>(18u32, 2u32) }
                )
                .read_only(::parallax::__private::read_only::< <Invoice as __InvoiceTypes<1>>::Type>())
            )
        },
    ] {
        assert!(
            output.to_string().contains(&expected.to_string()),
            "{expected}\n{output}"
        );
    }
}

#[test]
fn the_value_object_grammar_refuses_what_it_cannot_read() {
    let refusals = [
        (
            quote! { #[parallax(table = "addresses")] pub struct Address { pub street: String } },
            "a value object declares no header",
        ),
        (
            quote! { pub enum Address { Home } },
            "`#[derive(ValueObject)]` applies to a struct with named fields",
        ),
        (
            quote! { pub struct Address(String); },
            "`#[derive(ValueObject)]` applies to a struct with named fields",
        ),
        (
            quote! { pub struct Address { #[parallax(column = "st")] pub street: String } },
            "the entity field that holds the value object names its column",
        ),
        (
            quote! { pub struct Address { #[parallax(primary_key)] pub street: String } },
            "no member of it is a primary key",
        ),
        (
            quote! { pub struct Address { #[parallax(key_sequence("s"))] pub id: i64 } },
            "no member of it is a primary key",
        ),
        (
            quote! { pub struct Address { #[parallax(read_only)] pub street: String } },
            "no member of it is read-only",
        ),
        (
            quote! { pub struct Address { #[parallax(max_length = 9)] pub street: String } },
            "declares no length bound",
        ),
        (
            quote! { pub struct Address { #[parallax(parent)] pub street: String } },
            "it names no parent",
        ),
        (
            quote! { pub struct Address { #[parallax(nullable)] pub street: String } },
            "unknown value object field key",
        ),
        (
            quote! { pub struct Address { #[parallax(name = "a", name = "b")] pub street: String } },
            "this key is declared twice",
        ),
        (
            quote! { pub struct Address { #[parallax(name = "Street")] pub street: String } },
            "is not a member name",
        ),
        (
            quote! {
                pub struct Address {
                    pub street_name: String,
                    #[parallax(name = "streetName")]
                    pub street: String,
                }
            },
            "another member already has the canonical name `streetName`",
        ),
    ];
    for (input, message) in refusals {
        let output = value_object_refusal(input);
        assert!(output.contains(message), "{output}");
    }
}
