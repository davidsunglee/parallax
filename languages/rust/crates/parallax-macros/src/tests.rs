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
                        ::parallax::__private::attribute("id", {
                            const SCALAR: ::parallax::__private::ScalarAttribute =
                                ::parallax::__private::scalar::<i64>();
                            SCALAR
                        })
                        .primary_key(::parallax::__private::key::<i64>(
                            ::parallax::PrimaryKeyGeneration::ApplicationAssigned
                        )),
                        ::parallax::__private::attribute("stockCode", {
                            const SCALAR: ::parallax::__private::ScalarAttribute =
                                ::parallax::__private::scalar::<String>();
                            SCALAR
                        })
                        .column(::core::option::Option::Some("stock_cd"))
                        .read_only(true)
                        .max_length(::parallax::__private::max_length::<String>(20u32)),
                        ::parallax::__private::attribute("type", {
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
        quote!(
            ::parallax::__private::version::<i32>("rev")
                .column(::core::option::Option::Some("ver"))
        ),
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
        defaults.contains(&quote!(::parallax::__private::version::<i64>("version")).to_string())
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
fn a_temporality_or_version_header_the_grammar_refuses_is_a_compile_error() {
    let cases = [
        (
            quote!(
                #[parallax(table = "t", temporality = valid_time)]
                struct Order {
                    id: i64,
                }
            ),
            "`temporality` is `nontemporal`, `transaction_time` or `bitemporal`",
        ),
        (
            quote!(
                #[parallax(table = "t", temporality = bitemporal, temporality = bitemporal)]
                struct Order {
                    id: i64,
                }
            ),
            "declared twice",
        ),
        (
            quote!(
                #[parallax(table = "t", optimistic_locking(version: i64), optimistic_locking(v: i32))]
                struct Order {
                    id: i64,
                }
            ),
            "declared twice",
        ),
        (
            quote!(
                #[parallax(table = "t", optimistic_locking(version: i64, width = "8"))]
                struct Order {
                    id: i64,
                }
            ),
            "unknown version key",
        ),
        (
            quote!(
                #[parallax(table = "t", optimistic_locking(version: i64, column = "a", column = "b"))]
                struct Order {
                    id: i64,
                }
            ),
            "declared twice",
        ),
        (
            quote!(
                #[parallax(table = "t", optimistic_locking(version: i64, column = ""))]
                struct Order {
                    id: i64,
                }
            ),
            "this name is empty",
        ),
        (
            quote!(
                #[parallax(table = "t", optimistic_locking(version: i64, name = "Version"))]
                struct Order {
                    id: i64,
                }
            ),
            "`Version` is not a member name",
        ),
        (
            quote!(
                #[parallax(table = "t", optimistic_locking(id: i64))]
                struct Order {
                    id: i64,
                }
            ),
            "another member already has the canonical name `id`",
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
        quote!(numeric(1, 0), numeric(2, 0)),
        quote!(primary_key, key_sequence("a"), key_sequence("b")),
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
fn a_key_sequence_or_numeric_the_grammar_refuses_is_a_compile_error() {
    let cases = [
        (
            quote!(key_sequence("order_id")),
            "this field is not `primary_key`",
        ),
        (quote!(primary_key, key_sequence("")), "this name is empty"),
        (
            quote!(primary_key, key_sequence("s", batch_size = 0)),
            "this is a count from 1 to 9223372036854775807",
        ),
        (
            quote!(primary_key, key_sequence("s", increment_size = -1)),
            "this is a count from 1 to 9223372036854775807",
        ),
        (
            quote!(
                primary_key,
                key_sequence("s", initial_value = 9223372036854775808)
            ),
            "this is a 64-bit signed integer",
        ),
        (
            quote!(
                primary_key,
                key_sequence("s", batch_size = 1, batch_size = 2)
            ),
            "declared twice",
        ),
        (
            quote!(primary_key, key_sequence("s", pool = 2)),
            "unknown key-sequence key",
        ),
        (quote!(numeric(-1, 0)), "this is a count of digits"),
        (quote!(numeric(1, 4294967296)), "this is a count of digits"),
        (
            quote!(numeric(1, 0, 0)),
            "`numeric` takes a precision and a scale",
        ),
    ];
    for (key, message) in cases {
        let output = refusal(quote! {
            #[parallax(table = "t")]
            struct Order {
                #[parallax(#key)]
                id: i64,
            }
        });
        assert!(output.contains(message), "{message}\n{output}");
    }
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
