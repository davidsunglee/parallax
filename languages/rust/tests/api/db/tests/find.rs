mod common;

use common::{
    AppError, Reading, TestDatabase, Wallet, ada, connect, database, failure, grace, retype_column,
    scope, store_literal, store_null,
};
use parallax::prelude::*;
use parallax::{ErrorKind, FieldValue, Node, Value, Wire};
use parallax_postgres::{PostgresAdapter, PostgresBinding};
use serde_json::json;

fn wire_values(node: &Node<Wire>) -> Vec<Option<Value>> {
    node.values()
        .map(|value| value.and_then(FieldValue::scalar).cloned())
        .collect()
}

fn ada_values() -> Vec<Option<Value>> {
    vec![
        Some(Value::from("ada")),
        Some(Value::Int64(1)),
        Some(Value::Int64(100)),
        Some(Value::Null),
    ]
}

#[tokio::test(flavor = "multi_thread")]
async fn a_keyed_find_reads_the_same_row_from_a_scope_as_typed_and_wire() {
    let database = database().await;
    let db = scope(&database).await;
    let typed = db.find(Wallet::filter(|w| w.id.eq(1))).one().await.unwrap();
    let wire = db
        .find(Wire::query("Wallet").eq("id", 1_i64))
        .one()
        .await
        .unwrap();
    assert_eq!(*typed, ada());
    assert_eq!(wire_values(&wire), ada_values());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_keyed_find_reads_the_same_row_in_a_read_only_transaction() {
    let database = database().await;
    let db = scope(&database).await;
    let (typed, wire) = db
        .read_only(async |tx| {
            let typed = tx.find(Wallet::filter(|w| w.id.eq(2))).one().await?;
            let wire = tx.find(Wire::query("Wallet").eq("id", 2_i64)).one().await?;
            Ok::<_, AppError>((typed, wire))
        })
        .await
        .unwrap();
    assert_eq!(*typed, grace());
    assert_eq!(wire.to_wire(), typed.to_wire());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_keyed_find_reads_the_same_row_in_a_writable_transaction() {
    let database = database().await;
    let db = scope(&database).await;
    let (typed, wire) = db
        .transact(async |tx| {
            let typed = tx.find(Wallet::filter(|w| w.id.eq(1))).one().await?;
            let wire = tx.find(Wire::query("Wallet").eq("id", 1_i64)).one().await?;
            Ok::<_, AppError>((typed, wire))
        })
        .await
        .unwrap();
    assert_eq!(*typed, ada());
    assert_eq!(wire_values(&wire), ada_values());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unfiltered_find_reads_every_row() {
    let database = database().await;
    let db = scope(&database).await;
    let wallets = db.find(Wallet::all()).await.unwrap();
    let mut read: Vec<Wallet> = wallets.iter().map(|wallet| (*wallet).clone()).collect();
    read.sort_by_key(|wallet| wallet.id);
    assert_eq!(read, [ada(), grace()]);
    assert_eq!(wallets.len(), 2);
    assert!(!wallets.is_empty());
    assert_eq!((&wallets).into_iter().count(), 2);
    let rows = db.find(Wire::query("Wallet")).await.unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows.edition(), wallets.edition());
}

#[tokio::test(flavor = "multi_thread")]
async fn every_scalar_type_a_read_carries_round_trips_to_wire() {
    let database = database().await;
    let db = scope(&database).await;
    let reading = db.find(Reading::all()).one().await.unwrap();
    assert_eq!(
        *reading,
        Reading {
            id: 7,
            flagged: true,
            ratio: 0.5,
            measure: 2.25,
            sensor: Some(3),
            previous: Some(40),
            checked: Some(false),
            drift: Some(1.5),
            gain: Some(0.125),
        }
    );
    let wire = db.find(Wire::query("Reading")).one().await.unwrap();
    assert_eq!(wire.to_wire(), reading.to_wire());
    assert_eq!(
        serde_json::to_value(reading.to_wire()).unwrap(),
        json!({
            "id": 7, "flagged": true, "ratio": 0.5, "measure": 2.25, "sensor": 3,
            "previous": 40, "checked": false, "drift": 1.5, "gain": 0.125,
        })
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn to_wire_projects_a_node_to_its_canonical_json_in_field_order() {
    let database = database().await;
    let db = scope(&database).await;
    let wallet = db.find(Wallet::filter(|w| w.id.eq(1))).one().await.unwrap();
    let wire = wallet.to_wire();
    assert_eq!(
        wire.iter().map(|(name, _)| name).collect::<Vec<_>>(),
        ["owner", "id", "balance", "note"]
    );
    assert_eq!(wire.get("balance"), Some(&Value::Int64(100)));
    assert_eq!(wire.get("missing"), None);
    assert_eq!(
        serde_json::to_string(&wire).unwrap(),
        r#"{"owner":"ada","id":1,"balance":100,"note":null}"#
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_empty_result_is_an_empty_snapshot_under_the_edition() {
    let database = database().await;
    let db = scope(&database).await;
    let none = db.find(Wallet::filter(|w| w.id.eq(99))).await.unwrap();
    assert!(none.is_empty());
    assert!(none.first().is_none());
    let some = db.find(Wallet::all()).await.unwrap();
    assert_eq!(none.edition(), some.edition());
    assert!(
        db.find(Wallet::filter(|w| w.id.eq(99)))
            .optional()
            .await
            .unwrap()
            .is_none()
    );
    let missing = db
        .find(Wallet::filter(|w| w.id.eq(99)))
        .one()
        .await
        .unwrap_err();
    assert_eq!(
        (missing.kind(), missing.code(), missing.edition()),
        (ErrorKind::NoResult, "no-result-found", Some(some.edition()))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn cardinality_is_strict() {
    let database = database().await;
    database.query("update px.wallet set balance = 0").await;
    let db = scope(&database).await;
    let both = || db.find(Wallet::filter(|w| w.balance.eq(0)));
    assert_eq!(
        failure(both().one().await),
        (ErrorKind::TooManyResults, "too-many-results-found")
    );
    assert_eq!(
        failure(both().optional().await),
        (ErrorKind::TooManyResults, "too-many-results-found")
    );
    let found = db
        .find(Wallet::filter(|w| w.owner.eq("grace")))
        .optional()
        .await
        .unwrap();
    assert_eq!(found.map(|wallet| wallet.id), Some(2));
}

#[tokio::test(flavor = "multi_thread")]
async fn invalid_stored_data_fails_the_read_in_both_representations() {
    let database = database().await;
    store_null(&database, "wallet", "owner", 1).await;
    let db = scope(&database).await;
    let invalid = (ErrorKind::InvalidData, "stored-data-attribute-null");
    assert_eq!(
        failure(db.find(Wallet::filter(|w| w.id.eq(1))).one().await),
        invalid
    );
    assert_eq!(
        failure(db.find(Wire::query("Wallet").eq("id", 1_i64)).await),
        invalid
    );
    let checked = db.find(Wallet::all()).checked().await.unwrap();
    let invalid = checked.iter().find_map(Result::err).unwrap();
    let found: Vec<_> = invalid
        .issues()
        .iter()
        .map(|issue| (issue.field(), issue.key()))
        .collect();
    assert_eq!(found, [(Some("owner"), Some(&[Value::Int64(1)][..]))]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stored_float_that_is_not_finite_fails_the_read_and_a_negative_zero_reads_as_zero() {
    let database = database().await;
    store_literal(&database, "reading", "ratio", 7, "'-0'").await;
    store_literal(&database, "reading", "measure", 7, "'NaN'").await;
    let db = scope(&database).await;
    let invalid = (ErrorKind::InvalidData, "stored-data-leaf-undecodable");
    assert_eq!(failure(db.find(Reading::all()).await), invalid);
    assert_eq!(failure(db.find(Wire::query("Reading")).await), invalid);
    store_literal(&database, "reading", "measure", 7, "'-0'").await;
    let reading = db.find(Reading::all()).one().await.unwrap();
    assert!(reading.ratio.is_sign_positive() && reading.measure.is_sign_positive());
    let wire = db.find(Wire::query("Reading")).one().await.unwrap();
    assert!(
        matches!(wire.to_wire().get("measure"), Some(Value::Float64(zero)) if zero.is_sign_positive())
    );
    let json = serde_json::to_string(&wire.to_wire()).unwrap();
    assert!(json.contains(r#""ratio":0.0,"measure":0.0"#), "{json}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_float_operand_that_is_not_finite_is_refused() {
    let database = database().await;
    let db = scope(&database).await;
    let refused = (ErrorKind::Usage, "operand-invalid");
    assert_eq!(
        failure(db.find(Reading::filter(|r| r.measure.eq(f64::NAN))).await),
        refused
    );
    assert_eq!(
        failure(
            db.find(Wire::query("Reading").eq("gain", f64::INFINITY))
                .await
        ),
        refused
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_optional_field_compares_with_a_value_of_the_type_it_holds() {
    let database = database().await;
    let db = scope(&database).await;
    let reading = db
        .find(Reading::filter(|r| r.sensor.eq(3)))
        .one()
        .await
        .unwrap();
    assert_eq!(reading.id, 7);
    let wallet = db
        .find(Wallet::filter(|w| w.note.eq("savings")))
        .one()
        .await
        .unwrap();
    assert_eq!(*wallet, grace());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cell_of_another_type_fails_the_read_as_invalid_data() {
    let database = database().await;
    retype_column(&database, "wallet", "balance", "text").await;
    let db = scope(&database).await;
    assert_eq!(
        failure(db.find(Wallet::all()).await),
        (ErrorKind::InvalidData, "stored-data-leaf-undecodable")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wire_query_names_an_entity_and_a_field_the_model_holds() {
    let database = database().await;
    let db = scope(&database).await;
    assert_eq!(
        failure(db.find(Wire::query("sales.Wallet")).await),
        (ErrorKind::Usage, "entity-not-in-model")
    );
    assert_eq!(
        failure(db.find(Wire::query("Wallet").eq("color", "red")).await),
        (ErrorKind::Usage, "path-unknown-member")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_database_serves_a_descriptor_model_through_wire_alone() {
    let database = database().await;
    let model = common::model().domain_model().clone();
    let db = parallax::Database::connect(common::adapter(&database), model, common::binding())
        .await
        .unwrap()
        .using_database_login();
    let wallet = db
        .find(Wire::query("Wallet").eq("id", 2_i64))
        .one()
        .await
        .unwrap();
    assert_eq!(wallet.to_wire().get("owner"), Some(&Value::from("grace")));
    assert_eq!(
        failure(db.find(Wallet::all()).await),
        (ErrorKind::Usage, "entity-type-not-in-model")
    );
}

mod impostor {
    use parallax::prelude::*;

    /// A struct declaring the same entity as `common::Wallet`.
    #[derive(Entity, Debug)]
    #[parallax(table = "wallet")]
    pub struct Wallet {
        pub owner: String,
        #[parallax(primary_key)]
        pub id: i64,
        pub balance: i64,
        pub note: Option<String>,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_struct_the_model_does_not_serve_is_refused_even_under_the_same_identity() {
    let database = database().await;
    let db = scope(&database).await;
    assert_eq!(impostor::Wallet::IDENTITY, Wallet::IDENTITY);
    assert_eq!(
        failure(db.find(impostor::Wallet::all()).await),
        (ErrorKind::Usage, "entity-type-not-in-model")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_root_reads_correctly_through_a_cache_of_one_statement() {
    let database = database().await;
    let db = parallax::Database::connect(
        common::adapter(&database),
        common::model(),
        common::binding(),
    )
    .statement_cache_capacity(1)
    .await
    .unwrap()
    .using_database_login();
    let mut read = Vec::new();
    for id in [1, 2, 1] {
        let keyed = db
            .find(Wallet::filter(|w| w.id.eq(id)))
            .one()
            .await
            .unwrap();
        let all = db.find(Wallet::all()).await.unwrap();
        read.push((keyed.id, all.len()));
    }
    assert_eq!(read, [(1, 2), (2, 2), (1, 2)]);
}

/// A root on a database the server does not hold, which says so at its first
/// connection.
fn missing_root(
    database: &TestDatabase,
    binding: PostgresBinding,
) -> parallax::Connect<PostgresAdapter, parallax::TypedModel> {
    let endpoint = database.missing_database_endpoint().min_size(0);
    let adapter = PostgresAdapter::builder(endpoint).build();
    parallax::Database::connect(adapter, common::model(), binding)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connect_request_refuses_nothing_until_it_is_awaited() {
    let database = database().await;
    drop(missing_root(&database, PostgresBinding::default()).statement_cache_capacity(0));
    let refused = missing_root(&database, PostgresBinding::default())
        .statement_cache_capacity(0)
        .await
        .unwrap_err();
    assert_eq!(
        (refused.kind(), refused.code(), refused.edition()),
        (ErrorKind::Usage, "binding-resolution-rejected", None),
        "preparing the selection refuses first, before the root's own options"
    );
    let unreachable = missing_root(&database, common::binding())
        .await
        .unwrap_err();
    assert_eq!(
        (unreachable.kind(), unreachable.edition()),
        (ErrorKind::Unavailable, None)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_statement_cache_of_no_statements_is_refused_before_the_database_is_reached() {
    let database = database().await;
    let refused = missing_root(&database, common::binding())
        .statement_cache_capacity(0)
        .await
        .unwrap_err();
    assert_eq!(
        (refused.kind(), refused.code(), refused.edition()),
        (ErrorKind::Usage, "statement-cache-capacity-invalid", None)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_snapshot_reports_its_entity_size_origin_and_edition() {
    let database = database().await;
    let db = scope(&database).await;
    let snapshot = db.find(Wallet::all()).await.unwrap();
    let described = format!("{snapshot:?}");
    assert!(
        described.contains("Wallet") && described.contains("Standalone"),
        "{described}"
    );
    let node = snapshot.first().unwrap();
    assert!(format!("{node:?}").contains("owner"));
    let cloned = snapshot.clone();
    assert_eq!(cloned.len(), snapshot.len());
    let root = connect(&database).await;
    assert!(format!("{root:?}").starts_with("Database"));
    assert!(format!("{:?}", root.using_database_login()).starts_with("ScopedDatabase"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_key_set_find_reads_each_listed_row_once_in_every_context() {
    let database = database().await;
    let db = scope(&database).await;
    let query = || Wire::query("Wallet").is_in("id", [2_i64, 9, 1, 2]);
    let ids = |found: parallax::Snapshot<Wire>| {
        let mut ids: Vec<_> = found
            .iter()
            .map(|node| match node.to_wire().get("id") {
                Some(Value::Int64(id)) => *id,
                other => panic!("a wallet's key is an int64, not {other:?}"),
            })
            .collect();
        ids.sort_unstable();
        ids
    };
    let standalone = ids(db.find(query()).await.unwrap());
    let read_only = db
        .read_only(async |tx| Ok::<_, AppError>(ids(tx.find(query()).await?)))
        .await
        .unwrap();
    let writable = db
        .transact(async |tx| Ok::<_, AppError>(ids(tx.find(query()).await?)))
        .await
        .unwrap();
    assert_eq!([standalone, read_only, writable], [[1, 2]; 3]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_key_set_find_refuses_a_non_finite_float_and_an_unknown_field() {
    let database = database().await;
    let db = scope(&database).await;
    let refused = [
        Wire::query("Reading").is_in("measure", [1.0_f64, f64::NAN]),
        Wire::query("Wallet").is_in("purse", [1_i64]),
    ];
    let mut codes = Vec::new();
    for query in refused {
        codes.push(failure(db.find(query).await));
    }
    assert_eq!(
        codes,
        [
            (ErrorKind::Usage, "operand-invalid"),
            (ErrorKind::Usage, "path-unknown-member")
        ]
    );
}
