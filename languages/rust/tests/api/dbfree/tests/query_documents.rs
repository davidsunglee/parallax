//! A query document read into a `WireQuery` from text: a well-formed Object
//! Query reads, and any other document fails as the deserializer's error.

use parallax::WireQuery;

fn read(document: &str) -> Result<WireQuery, String> {
    serde_json::from_str(document).map_err(|error| error.to_string())
}

#[test]
fn a_well_formed_object_query_reads_whatever_model_it_names() {
    for document in [
        r#"{ "target": "Wallet", "predicate": { "true": {} } }"#,
        r#"{ "predicate": { "false": {} }, "target": "sales.Wallet" }"#,
        r#"{ "target": "Wallet", "predicate": { "eq": { "path": "Wallet.id", "value": 1 } } }"#,
        r#"{ "target": "Wallet", "predicate": { "eq": { "path": "sales.Wallet.owner", "value": "ada" } } }"#,
        r#"{ "target": "Wallet", "predicate": { "eq": { "path": "owner", "value": true } } }"#,
        r#"{ "target": "Wallet", "predicate": { "in": { "path": "Wallet.id", "values": [1, 2.5, "3"] } } }"#,
    ] {
        assert!(
            read(document).is_ok(),
            "{document}: {:?}",
            read(document).err()
        );
    }
}

#[test]
fn a_document_that_is_no_object_query_fails_as_the_deserializers_error() {
    for (document, message) in [
        (r#"{ "target": "Wallet" }"#, "missing field `predicate`"),
        (
            r#"{ "predicate": { "true": {} } }"#,
            "missing field `target`",
        ),
        (
            r#"{ "target": "Wallet", "predicate": { "true": {} }, "page": 1 }"#,
            "unknown field `page`",
        ),
        (
            r#"{ "target": "Wallet", "predicate": "true" }"#,
            "expected a predicate node",
        ),
        (
            r#"{ "target": "Wallet", "predicate": {} }"#,
            "a predicate node names no kind",
        ),
        (
            r#"{ "target": "Wallet", "predicate": { "true": {}, "false": {} } }"#,
            "a predicate node has one key",
        ),
        (
            r#"{ "target": "Wallet", "predicate": { "same": {} } }"#,
            "`same` is no predicate node",
        ),
        (
            r#"{ "target": "Wallet", "predicate": { "true": { "path": "Wallet.id" } } }"#,
            "unknown field `path`",
        ),
        (
            r#"{ "target": "Wallet", "predicate": { "eq": { "path": "Wallet.id", "value": null } } }"#,
            "a non-null string, number or boolean literal",
        ),
        (
            r#"{ "target": "Wallet", "predicate": { "eq": { "path": "Wallet.id", "value": [1] } } }"#,
            "a non-null string, number or boolean literal",
        ),
        (
            r#"{ "target": "Wallet", "predicate": { "eq": { "path": "Wallet.Id", "value": 1 } } }"#,
            "`Wallet.Id` is no predicate path",
        ),
        (
            r#"{ "target": "Wallet", "predicate": { "eq": { "path": "Wallet", "value": 1 } } }"#,
            "`Wallet` is no predicate path",
        ),
        (
            r#"{ "target": "Wallet", "predicate": { "in": { "path": "Wallet.id", "values": [] } } }"#,
            "compares Wallet.id with no values",
        ),
    ] {
        let error = read(document).expect_err(document);
        assert!(error.contains(message), "{document}: {error}");
    }
}
