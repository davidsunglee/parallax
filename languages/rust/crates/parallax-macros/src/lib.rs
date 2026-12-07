//! The derive macros behind `parallax`, which re-exports them.

mod canonical_name;
mod emit;
mod grammar;

use proc_macro2::TokenStream;
use syn::DeriveInput;

use crate::grammar::EntityInput;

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

#[cfg(test)]
mod tests {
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
                            <i64 as ::parallax::FieldType>::attribute("id").primary_key(true),
                            <String as ::parallax::FieldType>::attribute("stockCode")
                                .column(::core::option::Option::Some("stock_cd"))
                                .read_only(true)
                                .max_length(::parallax::__private::max_length::<String>(20u32)),
                            <String as ::parallax::FieldType>::attribute("type")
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
                "max_length is a positive count",
            ),
            (
                quote!(
                    #[parallax(table = "t")]
                    struct Order {
                        #[parallax(max_length = 5000000000)]
                        note: String,
                    }
                ),
                "max_length is a positive count",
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
                "this name is empty",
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
}
