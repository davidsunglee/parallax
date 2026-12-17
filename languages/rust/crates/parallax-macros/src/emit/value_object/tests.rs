use quote::quote;

use crate::value_object;

fn value_object_refusal(input: proc_macro2::TokenStream) -> String {
    let output = value_object(input).to_string();
    assert!(output.starts_with(":: core :: compile_error !"), "{output}");
    output
}

#[test]
fn a_value_object_expands_to_its_fields_declaration() {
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
            const ATTRIBUTES: ::core::primitive::usize = 0
                + ::parallax::__private::attribute_count::< <Address as __AddressTypes<0>>::Type>()
                + ::parallax::__private::attribute_count::< <Address as __AddressTypes<1>>::Type>()
                + ::parallax::__private::attribute_count::< <Address as __AddressTypes<2>>::Type>()
                + ::parallax::__private::attribute_count::< <Address as __AddressTypes<3>>::Type>();

            fn declaration() -> ::parallax::__private::ValueObjectDeclaration {
                ::parallax::__private::value_object([
                    ::parallax::__private::value_object_field(
                        "street",
                        const { ::parallax::__private::declared::< <Address as __AddressTypes<0>>::Type>() }
                    ),
                    ::parallax::__private::value_object_field(
                        "postCode",
                        const { ::parallax::__private::declared::< <Address as __AddressTypes<1>>::Type>() }
                    ),
                    ::parallax::__private::value_object_field(
                        "latitude",
                        const { ::parallax::__private::Declared::Attribute(
                            ::parallax::__private::numeric::< <Address as __AddressTypes<2>>::Type>(9u32, 6u32)
                        ) }
                    ),
                    ::parallax::__private::value_object_field(
                        "geo",
                        const { ::parallax::__private::declared::< <Address as __AddressTypes<3>>::Type>() }
                    )
                ])
            }

            fn decode(
                reader: &mut ::parallax::__private::DocumentReader,
            ) -> ::core::result::Result<
                Self,
                ::core::option::Option<::parallax::ConversionError>,
            > {
                ::core::result::Result::Ok(Self {
                    street: reader.read::< <Address as __AddressTypes<0>>::Type>()?,
                    zip: reader.read::< <Address as __AddressTypes<1>>::Type>()?,
                    latitude: reader.read::< <Address as __AddressTypes<2>>::Type>()?,
                    geo: reader.read::< <Address as __AddressTypes<3>>::Type>()?,
                })
            }

            fn encode(&self, writer: &mut ::parallax::__private::DocumentWriter) {
                writer.write::< <Address as __AddressTypes<0>>::Type>(&self.street);
                writer.write::< <Address as __AddressTypes<1>>::Type>(&self.zip);
                writer.write::< <Address as __AddressTypes<2>>::Type>(&self.latitude);
                writer.write::< <Address as __AddressTypes<3>>::Type>(&self.geo);
            }
        }
    };
    assert_eq!(output.to_string(), expected.to_string());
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
            "no field of it is a primary key",
        ),
        (
            quote! { pub struct Address { #[parallax(key_sequence("s"))] pub id: i64 } },
            "no field of it is a primary key",
        ),
        (
            quote! { pub struct Address { #[parallax(read_only)] pub street: String } },
            "no field of it is read-only",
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
            "is not a field name",
        ),
        (
            quote! {
                pub struct Address {
                    pub street_name: String,
                    #[parallax(name = "streetName")]
                    pub street: String,
                }
            },
            "another field already has the canonical name `streetName`",
        ),
    ];
    for (input, message) in refusals {
        let output = value_object_refusal(input);
        assert!(output.contains(message), "{output}");
    }
}
