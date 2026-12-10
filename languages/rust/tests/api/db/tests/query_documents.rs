//! A query document read into a `WireQuery`: the rows it selects, and the
//! model's refusals, which arrive from the read.

mod common;

use common::{database, failure, scope};
use parallax::{ErrorKind, Readable, Snapshot, Value, Wire, WireQuery};
use serde_json::{Value as Json, json};

fn document(query: &Json) -> WireQuery {
    serde_json::from_value(query.clone()).unwrap()
}

fn ids(snapshot: &Snapshot<Wire>) -> Vec<Value> {
    let mut ids: Vec<_> = snapshot
        .iter()
        .filter_map(|node| node.to_wire().get("id").cloned())
        .collect();
    ids.sort_by_key(|id| format!("{id:?}"));
    ids
}

#[tokio::test(flavor = "multi_thread")]
async fn a_document_selects_the_rows_its_builder_spelling_selects() {
    let database = database().await;
    let db = scope(&database).await;
    let pairs = [
        (
            json!({ "target": "Wallet", "predicate": { "true": {} } }),
            Wire::query("Wallet"),
        ),
        (
            json!({ "target": "Wallet", "predicate": { "eq": { "path": "Wallet.id", "value": 2 } } }),
            Wire::query("Wallet").eq("id", 2_i64),
        ),
        (
            json!({ "target": "Wallet", "predicate": { "eq": { "path": "Wallet.owner", "value": "ada" } } }),
            Wire::query("Wallet").eq("owner", "ada"),
        ),
        (
            json!({ "target": "Wallet", "predicate": { "in": { "path": "Wallet.id", "values": [2, 9, 1.0] } } }),
            Wire::query("Wallet").is_in("id", [2_i64, 9, 1]),
        ),
        (
            json!({ "target": "Reading", "predicate": { "eq": { "path": "Reading.ratio", "value": 0.5 } } }),
            Wire::query("Reading").eq("ratio", 0.5_f32),
        ),
    ];
    for (spelled, built) in pairs {
        let read = ids(&db.find(document(&spelled)).await.unwrap());
        assert_eq!(read, ids(&db.find(built).await.unwrap()), "{spelled}");
        assert!(!read.is_empty(), "{spelled}");
    }
    let none = json!({ "target": "Wallet", "predicate": { "false": {} } });
    assert!(db.find(document(&none)).await.unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn what_the_model_refuses_in_a_well_formed_document_fails_the_read() {
    let database = database().await;
    let db = scope(&database).await;
    let eq = |target: &str, path: &str, value: Json| json!({ "target": target, "predicate": { "eq": { "path": path, "value": value } } });
    let refused = [
        (eq("Purse", "Purse.id", json!(1)), "entity-not-in-model"),
        (
            eq("Wallet", "Wallet.purse", json!(1)),
            "path-unknown-member",
        ),
        (
            eq("Wallet", "Wallet.id.size", json!(1)),
            "path-unknown-member",
        ),
        (
            eq("Wallet", "id", json!(1)),
            "predicate-subject-outside-scope",
        ),
        (
            eq("Wallet", "Reading.id", json!(1)),
            "attribute-outside-active-position",
        ),
        (
            eq("Wallet", "sales.Wallet.id", json!(1)),
            "entity-not-in-model",
        ),
        (
            eq("Wallet", "Wallet.id", json!("one")),
            "neutral-literal-type-mismatch",
        ),
        (
            eq("Wallet", "Wallet.id", json!(1.5)),
            "neutral-literal-type-mismatch",
        ),
        (
            eq("Wallet", "Wallet.id", json!(9_223_372_036_854_775_808_u64)),
            "neutral-literal-out-of-space",
        ),
        (
            eq("Reading", "Reading.id", json!(2_147_483_648_i64)),
            "neutral-literal-out-of-space",
        ),
        (
            eq("Reading", "Reading.ratio", json!(1e39)),
            "neutral-literal-out-of-space",
        ),
    ];
    for (spelled, code) in refused {
        assert_eq!(
            failure(db.find(document(&spelled)).await),
            (ErrorKind::Usage, code),
            "{spelled}"
        );
    }
}
