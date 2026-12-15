//! A query document read into a `WireQuery` from text: a well-formed Object
//! Query reads, and any other document fails as the deserializer's error.

use parallax::WireQuery;

/// The query `document` reads into from its text, which its parsed tree
/// reads into alike.
fn read(document: &str) -> Result<WireQuery, String> {
    let text = serde_json::from_str::<WireQuery>(document).map_err(|error| error.to_string());
    let tree = serde_json::from_str::<serde_json::Value>(document)
        .and_then(serde_json::from_value::<WireQuery>);
    assert_eq!(text.is_ok(), tree.is_ok(), "{document}: {tree:?}");
    text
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
        r#"{ "target": "Wallet", "predicate": { "between": { "path": "Wallet.id", "lower": 1, "upper": 2 } } }"#,
        r#"{ "target": "Wallet", "predicate": { "isNull": { "path": "Wallet.note" } } }"#,
        r#"{ "target": "Wallet", "predicate": { "contains": { "path": "Wallet.owner", "value": "a", "caseInsensitive": true } } }"#,
        r#"{ "target": "Wallet", "predicate": { "notIn": { "values": [1] } } }"#,
        r#"{ "target": "Wallet", "predicate": { "or": { "operands": [{ "true": {} }, { "not": { "operand": { "group": { "operand": { "false": {} } } } } }] } } }"#,
        r#"{ "target": "Wallet", "predicate": { "true": {} }, "orderBy": [{ "attr": "Wallet.balance", "direction": "desc", "nulls": "first" }, { "attr": "sales.Wallet.id" }], "limit": 1 }"#,
        r#"{ "target": "Wallet", "predicate": { "true": {} }, "orderBy": [{ "attr": "Wallet.id", "direction": "asc", "nulls": "last" }] }"#,
        r#"{ "target": "Order", "predicate": { "true": {} }, "includes": [{ "segments": [{ "rel": "Order.items" }] }, { "segments": [{ "rel": "sales.Order.customer" }, { "rel": "Customer.orders" }] }] }"#,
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
        (r#"["Wallet", { "true": {} }]"#, "expected an object"),
        (
            r#"{ "target": "Wallet", "predicate": { "true": [] } }"#,
            "expected an object",
        ),
        (
            r#"{ "target": "Wallet", "predicate": { "eq": ["Wallet.id", 1] } }"#,
            "expected an object",
        ),
        (
            r#"{ "target": "Wallet", "predicate": { "in": ["Wallet.id", [1]] } }"#,
            "expected an object",
        ),
        (
            r#"{ "target": "", "predicate": { "true": {} } }"#,
            "`` is no entity name",
        ),
        (
            r#"{ "target": "wallet", "predicate": { "true": {} } }"#,
            "`wallet` is no entity name",
        ),
        (
            r#"{ "target": "sales_dept.Wallet", "predicate": { "true": {} } }"#,
            "`sales_dept.Wallet` is no entity name",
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
        refused(document, message);
    }
}

#[test]
fn a_node_or_clause_outside_its_shape_fails_as_the_deserializers_error() {
    for (document, message) in [
        (
            r#"{ "target": "Wallet", "predicate": { "notIn": { "values": [] } } }"#,
            "compares the bound scalar element with no values",
        ),
        (
            r#"{ "target": "Wallet", "predicate": { "isNull": {} } }"#,
            "missing field `path`",
        ),
        (
            r#"{ "target": "Wallet", "predicate": { "like": { "path": "Wallet.owner", "value": 1 } } }"#,
            "expected a string",
        ),
        (
            r#"{ "target": "Wallet", "predicate": { "and": { "operands": [{ "true": {} }] } } }"#,
            "joins 1 operand(s)",
        ),
        (
            r#"{ "target": "Wallet", "predicate": { "not": { "operands": [] } } }"#,
            "unknown field `operands`",
        ),
        (
            r#"{ "target": "Wallet", "predicate": { "true": {} }, "orderBy": [] }"#,
            "names no Sort Key",
        ),
        (
            r#"{ "target": "Wallet", "predicate": { "true": {} }, "orderBy": null }"#,
            "expected a sequence",
        ),
        (
            r#"{ "target": "Wallet", "predicate": { "true": {} }, "orderBy": [{ "attr": "Wallet.id", "direction": { "desc": null } }] }"#,
            "expected a string",
        ),
        (
            r#"{ "target": "Wallet", "predicate": { "true": {} }, "orderBy": [{ "attr": "Wallet.id", "nulls": { "first": null } }] }"#,
            "expected a string",
        ),
        (
            r#"{ "target": "Wallet", "predicate": { "true": {} }, "orderBy": [{ "attr": "balance" }] }"#,
            "`balance` is no attribute reference",
        ),
        (
            r#"{ "target": "Wallet", "predicate": { "true": {} }, "orderBy": [{ "attr": "Wallet.id", "direction": "up" }] }"#,
            "unknown variant `up`",
        ),
        (
            r#"{ "target": "Wallet", "predicate": { "true": {} }, "orderBy": [{ "attr": "Wallet.id", "nulls": "never" }] }"#,
            "unknown variant `never`",
        ),
        (
            r#"{ "target": "Wallet", "predicate": { "true": {} }, "orderBy": [{ "attr": "Wallet.id", "rank": 1 }] }"#,
            "unknown field `rank`",
        ),
        (
            r#"{ "target": "Wallet", "predicate": { "true": {} }, "limit": 0 }"#,
            "caps the roots at a positive integral count",
        ),
        (
            r#"{ "target": "Wallet", "predicate": { "true": {} }, "limit": -1 }"#,
            "caps the roots at a positive integral count",
        ),
        (
            r#"{ "target": "Wallet", "predicate": { "true": {} }, "limit": 1.5 }"#,
            "caps the roots at a positive integral count",
        ),
        (
            r#"{ "target": "Wallet", "predicate": { "true": {} }, "limit": "1" }"#,
            "caps the roots at a positive integral count",
        ),
        (
            r#"{ "target": "Wallet", "predicate": { "true": {} }, "limit": null }"#,
            "invalid type: null",
        ),
        (
            r#"{ "target": "Order", "predicate": { "true": {} }, "includes": [{ "segments": [] }] }"#,
            "an Include Path names no segment",
        ),
        (
            r#"{ "target": "Order", "predicate": { "true": {} }, "includes": [{ "segments": [{ "rel": "items" }] }] }"#,
            "`items` is no relationship reference",
        ),
        (
            r#"{ "target": "Order", "predicate": { "true": {} }, "includes": [{ "segments": [{ "rel": "Order.items", "narrowTo": [] }] }] }"#,
            "a Subtype Selection names no entity",
        ),
        (
            r#"{ "target": "Order", "predicate": { "true": {} }, "includes": [{ "path": "Order.items" }] }"#,
            "unknown field `path`",
        ),
    ] {
        refused(document, message);
    }
}

#[test]
fn a_malformed_narrowing_or_temporal_clause_fails_as_the_deserializers_error() {
    for (document, message) in [
        (
            r#"{ "target": "Order", "predicate": { "true": {} }, "narrowTo": [] }"#,
            "names no entity",
        ),
        (
            r#"{ "target": "Animal", "predicate": { "true": {} }, "narrowTo": ["dog"] }"#,
            "`dog` is no entity name",
        ),
        (
            r#"{ "target": "Animal", "predicate": { "narrow": { "to": ["Dog"] } } }"#,
            "missing field `operand`",
        ),
        (
            r#"{ "target": "Price", "predicate": { "true": {} }, "temporal": {} }"#,
            "selects in no dimension",
        ),
        (
            r#"{ "target": "Price", "predicate": { "true": {} }, "temporal": { "valid-time": "latest" } }"#,
            "a Temporal Selection: a mapping of one key",
        ),
        (
            r#"{ "target": "Price", "predicate": { "true": {} }, "temporal": { "valid-time": {} } }"#,
            "a Temporal Selection names no kind",
        ),
        (
            r#"{ "target": "Price", "predicate": { "true": {} }, "temporal": { "valid-time": { "asOf": "now" } } }"#,
            "`now` is no temporal coordinate",
        ),
        (
            r#"{ "target": "Price", "predicate": { "true": {} }, "temporal": { "valid-time": { "asOfRange": { "start": "2024-01-01T00:00:00Z", "end": "latest" } } } }"#,
            "`latest` is no finite instant",
        ),
        (
            r#"{ "target": "Price", "predicate": { "true": {} }, "temporal": { "valid-time": { "history": {}, "asOf": "latest" } } }"#,
            "a Temporal Selection has one key",
        ),
        (
            r#"{ "target": "Price", "predicate": { "true": {} }, "temporal": { "valid-time": { "since": "latest" } } }"#,
            "unknown variant `since`",
        ),
        (
            r#"{ "target": "Price", "predicate": { "true": {} }, "temporal": { "event-time": { "history": {} } } }"#,
            "unknown field `event-time`",
        ),
        (
            r#"{ "target": "Order", "predicate": { "true": {} }, "narrowTo": null }"#,
            "invalid type: null",
        ),
        (
            r#"{ "target": "Price", "predicate": { "true": {} }, "temporal": null }"#,
            "invalid type: null",
        ),
        (
            r#"{ "target": "Price", "predicate": { "true": {} }, "temporal": { "valid-time": { "asOf": "latest" }, "transaction-time": null } }"#,
            "invalid type: null",
        ),
        (
            r#"{ "target": "Order", "predicate": { "true": {} }, "includes": [{ "appliesTo": null, "segments": [{ "rel": "Order.items" }] }] }"#,
            "invalid type: null",
        ),
        (
            r#"{ "target": "Order", "predicate": { "true": {} }, "includes": [{ "segments": [{ "rel": "Order.items", "narrowTo": null }] }] }"#,
            "invalid type: null",
        ),
    ] {
        refused(document, message);
    }
}

#[test]
fn a_narrowing_and_a_temporal_selection_read_into_the_query() {
    for document in [
        r#"{ "target": "Animal", "predicate": { "true": {} }, "narrowTo": ["zoo.Dog", "Cat", "Cat"] }"#,
        r#"{ "target": "Animal", "predicate": { "and": { "operands": [{ "true": {} }, { "not": { "operand": { "narrow": { "to": ["Dog"], "operand": { "true": {} } } } } }] } } }"#,
        r#"{ "target": "Person", "predicate": { "any": { "path": "Person.pets", "where": { "narrow": { "path": "owner", "to": ["Person"], "operand": { "true": {} } } } } } }"#,
        r#"{ "target": "Animal", "predicate": { "true": {} }, "includes": [{ "segments": [{ "rel": "Animal.owner" }] }, { "appliesTo": ["Dog"], "segments": [{ "rel": "Animal.owner", "narrowTo": ["Staff"] }] }] }"#,
    ] {
        let query = read(document).unwrap_or_else(|error| panic!("{document}: {error}"));
        assert!(
            format!("{query:?}").contains(UNSELECTED),
            "{document}: {query:?}"
        );
    }
    let narrowed = read(
        r#"{ "target": "Person", "predicate": { "true": {} }, "includes": [{ "appliesTo": ["Staff"], "segments": [{ "rel": "Person.pets", "narrowTo": ["Dog"] }] }] }"#,
    )
    .unwrap();
    let narrowed = format!("{narrowed:?}");
    assert!(
        narrowed.contains(r#"applies_to: Some(SubtypeSelection { alternatives: ["Staff"] })"#)
            && narrowed.contains(r#"narrow_to: Some(SubtypeSelection { alternatives: ["Dog"] })"#),
        "{narrowed}"
    );
    for (document, selections) in [
        (
            r#"{ "target": "Price", "predicate": { "true": {} }, "temporal": { "valid-time": { "asOfRange": { "start": "2024-01-01T00:00:00Z", "end": "2025-01-01T00:00:00Z" } } } }"#,
            r#"temporal: TemporalSelections { valid: Some(Range(Serialized(String("2024-01-01T00:00:00Z")), Serialized(String("2025-01-01T00:00:00Z")))), tx: None }"#,
        ),
        (
            r#"{ "target": "Price", "predicate": { "true": {} }, "temporal": { "valid-time": { "asOf": "latest" }, "transaction-time": { "history": {} } }, "narrowTo": ["Price"] }"#,
            "temporal: TemporalSelections { valid: Some(Latest), tx: Some(History) }",
        ),
        (
            r#"{ "target": "Price", "predicate": { "true": {} }, "temporal": { "transaction-time": { "asOf": "2024-06-01T00:00:00Z" } } }"#,
            r#"temporal: TemporalSelections { valid: None, tx: Some(AsOf(Serialized(String("2024-06-01T00:00:00Z")))) }"#,
        ),
    ] {
        let query = read(document).unwrap_or_else(|error| panic!("{document}: {error}"));
        assert!(
            format!("{query:?}").contains(selections),
            "{document}: {query:?}"
        );
    }
    let unselected = read(r#"{ "target": "Wallet", "predicate": { "true": {} } }"#).unwrap();
    assert!(
        format!("{unselected:?}").contains(UNSELECTED),
        "{unselected:?}"
    );
}

/// A query's Temporal Selections where its document names none.
const UNSELECTED: &str = "temporal: TemporalSelections { valid: None, tx: None }";

#[test]
fn a_limit_reads_its_integral_value_however_the_number_is_written() {
    for limit in ["2", "2.0", "2e0", "0.2e1"] {
        let document = format!(
            r#"{{ "target": "Wallet", "predicate": {{ "true": {{}} }}, "limit": {limit} }}"#
        );
        let query = read(&document).unwrap_or_else(|error| panic!("{document}: {error}"));
        assert!(format!("{query:?}").contains("limit: Some(2)"), "{query:?}");
    }
}

/// Asserts that `document` fails to read with an error naming `message`.
fn refused(document: &str, message: &str) {
    let error = read(document).expect_err(document);
    assert!(error.contains(message), "{document}: {error}");
}

#[cfg(feature = "arbitrary-precision")]
#[test]
fn a_document_number_serde_json_hands_over_under_arbitrary_precision_keeps_its_written_digits() {
    for value in [
        "9007199254740993.0",
        "-9223372036854775809",
        "18446744073709551616",
    ] {
        let document = format!(
            r#"{{ "target": "Wallet", "predicate": {{ "eq": {{ "path": "Wallet.id", "value": {value} }} }} }}"#
        );
        let query = read(&document).unwrap_or_else(|error| panic!("{document}: {error}"));
        assert!(format!("{query:?}").contains(value), "{query:?}");
    }
}
