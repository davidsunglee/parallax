//! A query document read into a `WireQuery`: the rows it selects, and the
//! model's refusals, which arrive from the read.

mod common;

use common::{AppError, database, failure, scope};
use parallax::prelude::*;
use parallax::{Database, ErrorKind, Snapshot, Value, Wire, WireQuery};
use parallax_fixture_db::{PINNED_POSTGRES, provisioner};
use parallax_postgres::{PostgresAdapter, PostgresBinding};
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

#[tokio::test(flavor = "multi_thread")]
async fn a_document_number_a_reader_hands_over_as_a_binary64_binds_only_an_integer_it_names_alone()
{
    let database = database().await;
    database
        .query("insert into px.wallet (id, owner, balance) values (9007199254740993, 'lin', 0)")
        .await;
    let db = scope(&database).await;
    let eq = |value: &str| {
        serde_json::from_str::<WireQuery>(&format!(
            r#"{{ "target": "Wallet", "predicate": {{ "eq": {{ "path": "Wallet.id", "value": {value} }} }} }}"#
        ))
        .unwrap()
    };
    let exact = db.find(eq("9007199254740993")).await.unwrap();
    assert_eq!(ids(&exact), [Value::Int64(9_007_199_254_740_993)]);
    assert_eq!(
        failure(db.find(eq("9007199254740993.0")).await),
        (ErrorKind::Usage, "neutral-literal-type-mismatch")
    );
    assert_eq!(
        failure(db.find(eq("-9223372036854775809")).await),
        (ErrorKind::Usage, "neutral-literal-type-mismatch")
    );
}

mod sales {
    use parallax::prelude::*;

    #[derive(Entity, Debug, Clone, PartialEq)]
    #[parallax(namespace = "sales", table = "wallet")]
    pub struct Wallet {
        #[parallax(primary_key)]
        pub id: i64,
    }
}

mod audit {
    use parallax::prelude::*;

    #[derive(Entity, Debug, Clone, PartialEq)]
    #[parallax(namespace = "audit", table = "audit_wallet")]
    pub struct Wallet {
        #[parallax(primary_key)]
        pub id: i64,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_entity_name_two_namespaces_share_names_neither_entity() {
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    let model = || {
        TypedModel::builder()
            .entity::<sales::Wallet>()
            .entity::<audit::Wallet>()
            .build()
            .unwrap()
    };
    let binding = || {
        PostgresBinding::default()
            .namespace("sales", "px")
            .namespace("audit", "px")
    };
    database
        .create_tables(model().domain_model(), binding())
        .await;
    let db = Database::connect(
        PostgresAdapter::builder(database.endpoint()).build(),
        model(),
        binding(),
    )
    .await
    .unwrap()
    .using_database_login();
    let eq = |target: &str, path: &str| json!({ "target": target, "predicate": { "eq": { "path": path, "value": 1 } } });
    let ambiguous = (ErrorKind::Usage, "reference-ambiguous-entity-name");
    assert_eq!(failure(db.find(Wire::query("Wallet")).await), ambiguous);
    assert_eq!(
        failure(db.find(document(&eq("Wallet", "sales.Wallet.id"))).await),
        ambiguous
    );
    assert_eq!(
        failure(db.find(document(&eq("sales.Wallet", "Wallet.id"))).await),
        ambiguous
    );
    for target in ["sales.Wallet", "audit.Wallet"] {
        let path = format!("{target}.id");
        assert!(
            db.find(document(&eq(target, &path)))
                .await
                .unwrap()
                .is_empty()
        );
    }
}

/// The canonical spelling of an entity without a namespace is its bare name.
#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "purse", optimistic_locking(version: i32))]
pub struct Wallet {
    #[parallax(primary_key)]
    pub id: i64,
    pub owner: String,
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bare_name_reads_and_writes_the_entity_without_a_namespace() {
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    let model = TypedModel::builder()
        .entity::<Wallet>()
        .entity::<sales::Wallet>()
        .build()
        .unwrap();
    let binding = common::binding();
    database
        .create_tables(model.domain_model(), binding.clone())
        .await;
    database
        .query("insert into px.wallet (id) values (1), (2)")
        .await;
    let db = Database::connect(common::adapter(&database), model, binding)
        .await
        .unwrap()
        .using_database_login();
    db.transact(async |tx| {
        let wallet = |id: i64| Wire::object("Wallet").set("id", id).set("owner", "ada");
        for id in [1, 2, 3] {
            tx.insert(wallet(id)).await?;
        }
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    let eq = |target: &str, path: &str| {
        document(&json!({ "target": target, "predicate": { "eq": { "path": path, "value": 2 } } }))
    };
    let named = db.find(eq("Wallet", "Wallet.id")).one().await.unwrap();
    assert_eq!(named.to_wire().get("owner").unwrap(), &"ada".into());
    assert_eq!(
        failure(db.find(eq("sales.Wallet", "Wallet.id")).await),
        (ErrorKind::Usage, "attribute-outside-active-position")
    );
    db.transact(async |tx| {
        let node = tx.find(Wire::query("Wallet").eq("id", 1_i64)).one().await?;
        tx.amend(node.edit(|row| row.set("owner", "grace"))).await?;
        let stated = |id: i64| Wire::if_version("Wallet", id, "1".parse().unwrap());
        tx.amend(stated(2).edit(|row| row.set("owner", "lin")))
            .await?;
        tx.delete(stated(3)).await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    let purses = "select id, owner, version from px.purse order by id";
    assert_eq!(
        common::stored_rows(&database, purses).await,
        ["1 grace 2", "2 lin 2"]
    );
    let wallets = "select count(*) from px.wallet";
    assert_eq!(common::stored_rows(&database, wallets).await, ["2"]);
}
