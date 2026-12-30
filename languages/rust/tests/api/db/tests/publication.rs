//! Publishing a Model Edition while a root serves: what each read, stream
//! and transaction attempt adopts, the statements it runs, the keys the root
//! keeps, and the write sources an edition's reads leave behind.

mod common;

use std::sync::Mutex;

use common::{
    AppError, Item, Order, Reading, Wallet, adapter, binding, database, order_database, order_model,
};
use parallax::prelude::*;
use parallax::{Database, ErrorKind, ModelEdition, Node, ServingModel, prepare_model};
use parallax_fixture_db::{PINNED_POSTGRES, TestDatabase, provisioner};

fn wallets() -> TypedModel {
    TypedModel::builder().entity::<Wallet>().build().unwrap()
}

fn wallets_and_readings() -> TypedModel {
    TypedModel::builder()
        .entity::<Wallet>()
        .entity::<Reading>()
        .build()
        .unwrap()
}

/// A root on `database` serving what `serving` holds.
async fn serving_root(
    database: &TestDatabase,
    serving: &ServingModel<TypedModel>,
) -> parallax::ScopedDatabase {
    Database::connect_serving_model(adapter(database), serving)
        .await
        .unwrap()
        .using_database_login()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_typed_publication_serves_a_struct_its_binary_has_and_the_root_renders_its_own_sql() {
    let database = database().await;
    let a = prepare_model(wallets(), binding(), "a").unwrap();
    let serving = ServingModel::new(a.clone());
    let db = serving_root(&database, &serving).await;
    assert_eq!(db.find(Wallet::all()).await.unwrap().len(), 2);
    let unregistered = db.find(Reading::all()).await.unwrap_err();
    assert_eq!(
        (
            unregistered.kind(),
            unregistered.code(),
            unregistered.edition().map(ModelEdition::as_str)
        ),
        (ErrorKind::Usage, "entity-type-not-in-model", Some("a"))
    );

    serving
        .publish(
            prepare_model(wallets_and_readings(), binding(), "b").unwrap(),
            &a,
        )
        .unwrap();
    let readings = db.find(Reading::all()).await.unwrap();
    assert_eq!(
        (
            readings.edition().as_str(),
            readings.len(),
            readings.iter().next().unwrap().id
        ),
        ("b", 1, 7),
        "Reading holds the entity position Wallet held under a, so a statement rendered \
         under a would read the wallets"
    );
    assert_eq!(db.find(Wallet::all()).await.unwrap().edition(), "b");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_attempt_keeps_the_selection_it_adopted_and_its_retry_adopts_the_one_published() {
    let database = order_database().await;
    let a = prepare_model(order_model(), binding(), "a").unwrap();
    let serving = ServingModel::new(a.clone());
    let db = serving_root(&database, &serving).await;
    let attempts = Mutex::new(Vec::new());
    db.transact(async |tx| {
        let order = tx.find(Order::filter(|o| o.id.eq(1))).one().await?;
        let first = attempts.lock().unwrap().is_empty();
        if first {
            serving
                .publish(prepare_model(order_model(), binding(), "b").unwrap(), &a)
                .unwrap();
            database
                .query("update px.orders set version = version + 1 where id = 1")
                .await;
        }
        let reread = tx.find(Order::filter(|o| o.id.eq(2))).await?;
        attempts
            .lock()
            .unwrap()
            .push((tx.edition().to_string(), reread.edition().to_string()));
        tx.amend(order.edit(|o| o.region.set(Some("north".to_owned()))))
            .await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(
        attempts.into_inner().unwrap(),
        [
            ("a".to_owned(), "a".to_owned()),
            ("b".to_owned(), "b".to_owned())
        ],
        "the first attempt reads under a after b is published, and its retry adopts b"
    );
}

/// Shaped as `Order` is, so that a page of orders read under a selection
/// that holds it reads its rows instead.
#[derive(Entity, Debug)]
#[parallax(table = "ledger", optimistic_locking(version: i32))]
pub struct Ledger {
    #[parallax(primary_key)]
    pub id: i64,
    pub region: Option<String>,
}

fn ledger_model() -> TypedModel {
    TypedModel::builder().entity::<Ledger>().build().unwrap()
}

fn orders_and_ledger() -> TypedModel {
    TypedModel::builder()
        .entity::<Order>()
        .entity::<Ledger>()
        .entity::<Item>()
        .build()
        .unwrap()
}

fn rows(orders: impl IntoIterator<Item = Node<Order>>) -> Vec<(i64, Option<String>)> {
    orders
        .into_iter()
        .map(|order| (order.id, order.region.clone()))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stream_keeps_the_selection_its_first_page_adopted_and_an_unpolled_one_adopts_later() {
    let database = order_database().await;
    database
        .create_tables(ledger_model().domain_model(), binding())
        .await;
    database
        .query(
            "insert into px.ledger (id, region, version) values \
             (1, 'ledger', 1), (2, 'ledger', 1), (3, 'ledger', 1), (4, 'ledger', 1), \
             (5, 'ledger', 1)",
        )
        .await;
    let orders = vec![
        (1, Some("east".to_owned())),
        (2, None),
        (3, Some("west".to_owned())),
        (4, None),
        (5, Some("east".to_owned())),
    ];
    let a = prepare_model(order_model(), binding(), "a").unwrap();
    let serving = ServingModel::new(a.clone());
    let db = serving_root(&database, &serving).await;
    let mut running = db.stream(Order::all()).page_size(2);
    let mut unpolled = db.stream(Order::all()).page_size(2);
    let first = running.try_next().await.unwrap().unwrap();
    serving
        .publish(
            prepare_model(orders_and_ledger(), binding(), "b").unwrap(),
            &a,
        )
        .unwrap();
    let (rest, ended) = common::drained(&mut running).await;
    assert!(ended.is_none());
    assert_eq!(running.edition().map(ModelEdition::as_str), Some("a"));
    assert_eq!(
        rows(std::iter::once(first).chain(rest)),
        orders,
        "Ledger holds the entity position Order held under a, so a later page read \
         under b would read the ledger"
    );
    let (read, ended) = common::drained(&mut unpolled).await;
    assert!(ended.is_none());
    assert_eq!(
        (unpolled.edition().map(ModelEdition::as_str), rows(read)),
        (Some("b"), orders)
    );
    assert_eq!(db.find(Order::all()).await.unwrap().edition(), "b");
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "badge")]
pub struct Badge {
    #[parallax(primary_key, key_sequence("badge_ids", batch_size = 10))]
    pub id: i64,
    pub holder: String,
}

fn badges() -> TypedModel {
    TypedModel::builder().entity::<Badge>().build().unwrap()
}

fn badges_and_wallets() -> TypedModel {
    TypedModel::builder()
        .entity::<Badge>()
        .entity::<Wallet>()
        .build()
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_publication_that_keeps_a_sequence_and_its_settings_keeps_the_roots_reserved_keys() {
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    database
        .create_tables(badges_and_wallets().domain_model(), binding())
        .await;
    let a = prepare_model(badges(), binding(), "a").unwrap();
    let serving = ServingModel::new(a.clone());
    let db = serving_root(&database, &serving).await;
    let next = async || {
        db.transact(async |tx| {
            Ok::<_, AppError>((tx.edition().clone(), tx.next_key::<Badge>().await?))
        })
        .await
        .unwrap()
    };
    let (under_a, first) = next().await;
    serving
        .publish(
            prepare_model(badges_and_wallets(), binding(), "b").unwrap(),
            &a,
        )
        .unwrap();
    let (under_b, second) = next().await;
    assert_eq!(
        (under_a.as_str(), first, under_b.as_str(), second),
        ("a", 1, "b", 2)
    );
    assert_eq!(
        database
            .query("select last_value from px.badge_ids")
            .await
            .remove(0)
            .remove(0)
            .as_deref(),
        Some("1"),
        "the second key comes from the block the root reserved under a"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_object_read_under_one_edition_backs_no_write_under_the_next() {
    let database = order_database().await;
    let a = prepare_model(order_model(), binding(), "a").unwrap();
    let serving = ServingModel::new(a.clone());
    let db = serving_root(&database, &serving).await;
    let read: Node<Order> = db
        .transact(async |tx| Ok::<_, AppError>(tx.find(Order::filter(|o| o.id.eq(1))).one().await?))
        .await
        .unwrap();
    serving
        .publish(prepare_model(order_model(), binding(), "b").unwrap(), &a)
        .unwrap();
    let refused = db
        .transact(async |tx| {
            tx.amend(read.edit(|o| o.region.set(Some("north".to_owned()))))
                .await
        })
        .await
        .unwrap_err();
    assert_eq!(
        (refused.code(), refused.edition().map(ModelEdition::as_str)),
        ("write-evidence-unavailable", Some("b"))
    );
}
