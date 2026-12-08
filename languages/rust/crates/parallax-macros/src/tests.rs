use quote::quote;

use super::entity;

fn refusal(input: proc_macro2::TokenStream) -> String {
    let output = entity(input).to_string();
    assert!(output.starts_with(":: core :: compile_error !"), "{output}");
    output
}

#[test]
fn a_plain_entity_expands_to_its_declaration_and_field_tokens() {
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
        #[doc = "The field tokens of [`Product`]."]
        pub struct ProductFields {
            pub id: ::parallax::Field<Product, i64>,
            pub sku: ::parallax::Field<Product, String>,
            pub r#type: ::parallax::Field<Product, String>,
        }

        #[automatically_derived]
        impl ::parallax::Entity for Product {
            type Fields = ProductFields;
            const FIELDS: ProductFields = ProductFields {
                id: ::parallax::Field::new("id"),
                sku: ::parallax::Field::new("stockCode"),
                r#type: ::parallax::Field::new("type"),
            };
            const IDENTITY: ::parallax::EntityIdentity =
                ::parallax::EntityIdentity::new(::core::option::Option::Some("sales"), "Product");

            fn declaration() -> ::parallax::__private::EntityDeclaration {
                ::parallax::__private::EntityDeclaration::new(<Self as ::parallax::Entity>::IDENTITY)
                    .table(::core::option::Option::Some("products"))
                    .persistence(::core::option::Option::Some(::parallax::PersistenceMode::ReadOnly))
                    .attributes([
                        ::parallax::__private::attribute("id", ::core::option::Option::None, {
                            const SCALAR: ::parallax::__private::ScalarAttribute =
                                ::parallax::__private::scalar::<i64>();
                            SCALAR
                        })
                        .primary_key(::parallax::__private::key::<i64>(
                            ::parallax::PrimaryKeyGeneration::ApplicationAssigned
                        )),
                        ::parallax::__private::attribute("stockCode", ::core::option::Option::Some("stock_cd"), {
                            const SCALAR: ::parallax::__private::ScalarAttribute =
                                ::parallax::__private::scalar::<String>();
                            SCALAR
                        })
                        .read_only(true)
                        .max_length(::parallax::__private::max_length::<String>(20u32)),
                        ::parallax::__private::attribute("type", ::core::option::Option::None, {
                            const SCALAR: ::parallax::__private::ScalarAttribute =
                                ::parallax::__private::scalar::<String>();
                            SCALAR
                        })
                    ])
                    .indices([::parallax::__private::IndexDeclaration::new(
                        "products_sku",
                        [
                            <Self as ::parallax::Entity>::FIELDS.sku.name(),
                            <Self as ::parallax::Entity>::FIELDS.r#type.name()
                        ],
                        true,
                    )])
            }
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
        quote!(.primary_key(::parallax::__private::key::<i64>(
            ::parallax::__private::key_sequence::<i64>(::parallax::KeySequence::new(
                "order_id",
                ::core::option::Option::Some(50i64),
                ::core::option::Option::Some(-5i64),
                ::core::option::Option::Some(2i64),
            ))
        ))),
        quote!(::parallax::__private::numeric::<Decimal>(18u32, 2u32)),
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
    let output = entity(quote! {
        #[parallax(tag_value = "card")]
        pub struct CardPayment {
            #[parallax(parent)]
            pub payment: Payment,
            pub last_four: String,
        }
    });
    let expected = quote! {
        #[doc = "The field tokens of [`CardPayment`]."]
        pub struct CardPaymentFields {
            pub last_four: ::parallax::Field<CardPayment, String>,
            pub payment: <Payment as ::parallax::Entity>::Fields,
        }

        #[automatically_derived]
        impl ::core::ops::Deref for CardPaymentFields {
            type Target = <Payment as ::parallax::Entity>::Fields;

            fn deref(&self) -> &Self::Target {
                &self.payment
            }
        }

        #[automatically_derived]
        impl ::parallax::Entity for CardPayment {
            type Fields = CardPaymentFields;
            const FIELDS: CardPaymentFields = CardPaymentFields {
                last_four: ::parallax::Field::new("lastFour"),
                payment: <Payment as ::parallax::Entity>::FIELDS,
            };
            const IDENTITY: ::parallax::EntityIdentity =
                ::parallax::EntityIdentity::new(::core::option::Option::None, "CardPayment");

            fn declaration() -> ::parallax::__private::EntityDeclaration {
                ::parallax::__private::EntityDeclaration::new(<Self as ::parallax::Entity>::IDENTITY)
                    .attributes([
                        ::parallax::__private::attribute("lastFour", ::core::option::Option::None, {
                            const SCALAR: ::parallax::__private::ScalarAttribute =
                                ::parallax::__private::scalar::<String>();
                            SCALAR
                        })
                    ])
                    .inheritance(::core::option::Option::Some(
                        ::parallax::__private::concrete_subtype::<Payment>(
                            ::core::option::Option::Some("card")
                        )
                    ))
            }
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
