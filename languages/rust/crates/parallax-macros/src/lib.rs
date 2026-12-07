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
                const FIELDS: Self::Fields = ProductFields {
                    id: ::parallax::Field::new("id"),
                    sku: ::parallax::Field::new("stockCode"),
                    r#type: ::parallax::Field::new("type"),
                };
                const IDENTITY: ::parallax::EntityIdentity =
                    ::parallax::EntityIdentity::new(::core::option::Option::Some("sales"), "Product");

                fn declaration() -> ::parallax::__private::EntityDeclaration {
                    ::parallax::__private::EntityDeclaration::new(Self::IDENTITY)
                        .table(::core::option::Option::Some("products"))
                        .persistence(::core::option::Option::Some(::parallax::PersistenceMode::ReadOnly))
                        .attributes([
                            <i64 as ::parallax::FieldType>::attribute("id").primary_key(true),
                            <String as ::parallax::FieldType>::attribute("stockCode")
                                .column(::core::option::Option::Some("stock_cd"))
                                .read_only(true)
                                .max_length(::core::option::Option::Some(20u32)),
                            <String as ::parallax::FieldType>::attribute("type")
                        ])
                        .indices([::parallax::__private::IndexDeclaration::new(
                            "products_sku",
                            [Self::FIELDS.sku.name(), Self::FIELDS.r#type.name()],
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
                    #[parallax(persistence = a, persistence = b)]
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
