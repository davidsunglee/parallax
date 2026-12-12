//! A read delivered page by page: every root in the order a page follows,
//! each page's own connection and includes, and the one answer for each
//! way a stream stops short.

mod common;

use std::time::Duration;

use common::{AppError, app_failure};
use futures_util::StreamExt;
use futures_util::stream::FusedStream;
use parallax::prelude::*;
use parallax::{
    Concurrency, Database, Error, ErrorKind, Node, Readable, ScopedDatabase, SnapshotStream, Value,
    Wire,
};
use parallax_fixture_db::{PINNED_POSTGRES, TestDatabase, provisioner};
use parallax_postgres::{PostgresAdapter, PostgresBinding};
use tokio::time::{sleep, timeout};

#[derive(Entity, Debug)]
#[parallax(table = "st_order", optimistic_locking(version: i32))]
#[parallax(one_to_many(items: Item, join(id = order_id), order_by(id)))]
pub struct Order {
    #[parallax(primary_key)]
    pub id: i64,
    pub region: Option<String>,
}

/// No version member: a writable transaction's read of it takes a shared
/// row lock.
#[derive(Entity, Debug)]
#[parallax(table = "st_item")]
#[parallax(reverse_of(order: Order.items))]
pub struct Item {
    #[parallax(primary_key)]
    pub id: i64,
    pub order_id: i64,
}

fn model() -> TypedModel {
    TypedModel::builder()
        .entity::<Order>()
        .entity::<Item>()
        .build()
        .unwrap()
}

fn binding() -> PostgresBinding {
    PostgresBinding::default().default_schema("px")
}

/// Orders 1 to 5 in the regions east, none, west, none and east. Order 1
/// holds items 10 and 11, orders 2, 3 and 5 hold one item each, and order 4
/// holds none.
async fn database() -> TestDatabase {
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    database
        .create_tables(model().domain_model(), binding())
        .await;
    database
        .query(
            "create extension if not exists pgrowlocks; \
             insert into px.st_order (id, region, version) values \
             (1, 'east', 1), (2, null, 1), (3, 'west', 1), (4, null, 1), (5, 'east', 1); \
             insert into px.st_item (id, order_id) values \
             (10, 1), (11, 1), (20, 2), (30, 3), (50, 5)",
        )
        .await;
    database
}

/// A scope whose adapter holds `connections` connections and waits a
/// moment at most for one.
async fn scope(database: &TestDatabase, connections: usize) -> ScopedDatabase {
    let adapter = PostgresAdapter::builder(database.endpoint().max_size(connections))
        .acquire_timeout(Duration::from_secs(2))
        .build();
    Database::connect(adapter, model(), binding())
        .await
        .unwrap()
        .using_database_login()
}

/// Every key `stream` delivers, and what it answers after its last root.
async fn drained<R: Readable>(
    mut stream: SnapshotStream<'_, Order>,
    _: &R,
) -> (Vec<i64>, Result<Option<Node<Order>>, Error>) {
    let mut keys = Vec::new();
    loop {
        match stream.try_next().await {
            Ok(Some(order)) => keys.push(order.id),
            ended => return (keys, ended.and(stream.try_next().await)),
        }
    }
}

/// The keys `query` delivers through streams of pages of one, two, three
/// and nine roots, and of the default size, which must agree.
async fn keys(db: &ScopedDatabase, query: impl Fn() -> parallax::TypedQuery<Order>) -> Vec<i64> {
    let (whole, ended) = drained(db.stream(query()), db).await;
    assert!(matches!(ended, Ok(None)));
    for size in [1, 2, 3, 9] {
        let (keys, ended) = drained(db.stream(query()).page_size(size), db).await;
        assert_eq!(keys, whole, "pages of {size}");
        assert!(matches!(ended, Ok(None)));
    }
    whole
}

/// The kind and code of a failure a stream reported.
fn refused(ended: Result<Option<Node<Order>>, Error>) -> (ErrorKind, &'static str) {
    let error = ended.unwrap_err();
    (error.kind(), error.code())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stream_delivers_every_root_in_the_order_a_page_follows_whatever_its_page_size() {
    let database = database().await;
    let db = scope(&database, 2).await;
    assert_eq!(keys(&db, Order::all).await, [1, 2, 3, 4, 5]);
    assert_eq!(
        keys(&db, || Order::all().order_by(|o| o.region.asc())).await,
        [1, 5, 3, 2, 4],
        "a seek past a non-null leading coordinate reads the nulls after it"
    );
    assert_eq!(
        keys(&db, || Order::all()
            .order_by(|o| o.region.asc().nulls_first()))
        .await,
        [2, 4, 1, 5, 3],
        "a seek past a null coordinate placed first reads every non-null"
    );
    assert_eq!(
        keys(&db, || Order::all()
            .order_by(|o| (o.region.desc(), o.id.desc())))
        .await,
        [3, 5, 1, 4, 2],
        "a multi-term seek ties on each term before the one it passes"
    );
    assert_eq!(
        keys(&db, || Order::filter(|o| o
            .id
            .eq(2)
            .or(o.region.eq("east"))))
        .await,
        [1, 2, 5],
        "a disjunction keeps its meaning beside the seek"
    );
    assert_eq!(
        keys(&db, || Order::all().order_by(|o| o.id.desc()).limit(3)).await,
        [5, 4, 3],
        "the cap bounds every page"
    );
    let mut wire = db.stream(Wire::query("Order")).page_size(2);
    let mut wire_keys = Vec::new();
    while let Some(order) = wire.try_next().await.unwrap() {
        wire_keys.push(order.to_wire().get("id").cloned());
    }
    assert_eq!(wire_keys, [1, 2, 3, 4, 5].map(|id| Some(Value::Int64(id))));
}

mod elsewhere {
    use parallax::{Entity, Error, Readable, SnapshotStream};

    use super::Order;

    /// A stream opened and drained outside the module declaring its entity.
    pub async fn regions(db: &impl Readable) -> Result<Vec<Option<String>>, Error> {
        let mut orders: SnapshotStream<'_, Order> = db
            .stream(Order::all().order_by(|o| o.id.desc()))
            .page_size(2);
        let mut regions = Vec::new();
        while let Some(order) = orders.try_next().await? {
            regions.push(order.region.clone());
        }
        Ok(regions)
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stream_opens_from_any_module_on_any_reader() {
    let database = database().await;
    let db = scope(&database, 2).await;
    let east = || Some("east".to_owned());
    let expected = vec![east(), None, Some("west".to_owned()), None, east()];
    assert_eq!(elsewhere::regions(&db).await.unwrap(), expected);
    let in_transaction = db
        .read_only(async |tx| Ok::<_, AppError>(elsewhere::regions(tx).await?))
        .await
        .unwrap();
    assert_eq!(in_transaction, expected);
}

#[tokio::test(flavor = "multi_thread")]
async fn opening_a_stream_reaches_nothing_and_a_page_failure_follows_the_roots_before_it() {
    let database = database().await;
    let db = scope(&database, 2).await;
    let (keys, ended) = drained(db.stream(Order::all()).page_size(0), &db).await;
    assert_eq!(
        (keys, refused(ended)),
        (vec![], (ErrorKind::Usage, "query-clause-invalid"))
    );

    let mut orders = db
        .stream(Order::all().include(OrderFields::items))
        .page_size(2);
    let first = orders.try_next().await.unwrap().unwrap();
    let second = orders.try_next().await.unwrap().unwrap();
    database.query("drop table px.st_item").await;
    let unopened = db.stream(Order::all().include(OrderFields::items));
    assert_eq!(
        refused(orders.try_next().await),
        (ErrorKind::Database, "database-statement-failed")
    );
    assert!(
        matches!(orders.try_next().await, Ok(None)),
        "a failure is reported once"
    );
    assert!(orders.is_terminated());
    let (keys, ended) = drained(unopened, &db).await;
    assert_eq!(
        (keys, refused(ended).0),
        (vec![], ErrorKind::Database),
        "the stream opened before the table was dropped first reads after it"
    );
    let retained: Vec<i64> = first.items().unwrap().iter().map(|item| item.id).collect();
    assert_eq!((retained, second.id), (vec![10, 11], 2));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stream_shows_its_progress_and_reads_a_stored_coordinate_as_find_reads_it() {
    let database = database().await;
    let db = scope(&database, 2).await;
    let mut orders = db.stream(Order::all()).page_size(9);
    assert_eq!(
        format!("{orders:?}"),
        "SnapshotStream { page_size: 9, state: \"unread\" }"
    );
    orders.try_next().await.unwrap();
    assert!(format!("{orders:?}").contains("\"ready\""));
    while orders.try_next().await.unwrap().is_some() {}
    assert!(format!("{orders:?}").contains("\"ended\""));

    database
        .query("alter table px.st_order alter column region type integer using length(region)")
        .await;
    let by_region = || Order::all().order_by(|o| o.region.asc());
    let found = db.find(by_region()).await.unwrap_err();
    let (keys, ended) = drained(db.stream(by_region()), &db).await;
    let streamed = ended.unwrap_err();
    assert_eq!(
        (keys, streamed.kind(), streamed.code()),
        (vec![], found.kind(), found.code())
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_scope_stream_holds_no_connection_between_pages_and_owns_its_scope() {
    let database = database().await;
    let db = scope(&database, 1).await;
    let mut orders = db.stream(Order::all()).page_size(2);
    let mut keys = Vec::new();
    while let Some(order) = orders.try_next().await.unwrap() {
        keys.push(order.id);
        let found = db.find(Order::filter(|o| o.id.eq(order.id))).one().await;
        assert_eq!(
            found.unwrap().id,
            order.id,
            "the stream's one connection is free"
        );
    }
    assert_eq!(keys, [1, 2, 3, 4, 5]);

    let mut early = db.stream(Order::all()).page_size(2);
    assert_eq!(early.try_next().await.unwrap().unwrap().id, 1);
    drop(early);
    assert_eq!(db.find(Order::all()).await.unwrap().len(), 5);

    let owned = {
        let db = db.clone();
        db.stream(Order::all()).page_size(3)
    };
    let spawned = tokio::spawn(async move {
        let mut owned = owned;
        let mut keys = Vec::new();
        while let Some(order) = owned.try_next().await? {
            keys.push(order.id);
        }
        Ok::<_, Error>(keys)
    });
    assert_eq!(spawned.await.unwrap().unwrap(), [1, 2, 3, 4, 5]);
}

#[tokio::test(flavor = "multi_thread")]
async fn each_page_includes_for_its_own_roots_and_a_retained_node_keeps_its_page() {
    let database = database().await;
    let db = scope(&database, 2).await;
    let mut orders = db
        .stream(Order::all().include(OrderFields::items))
        .page_size(1);
    let first = orders.try_next().await.unwrap().unwrap();
    let mut rest = Vec::new();
    while let Some(order) = orders.try_next().await.unwrap() {
        let items: Vec<i64> = order.items().unwrap().iter().map(|item| item.id).collect();
        rest.push((order.id, items));
    }
    let items: Vec<i64> = first.items().unwrap().iter().map(|item| item.id).collect();
    assert_eq!(items, [10, 11]);
    assert!(first.to_wire().member("items").is_some());
    assert_eq!(
        rest,
        [(2, vec![20]), (3, vec![30]), (4, vec![]), (5, vec![50])]
    );
}

/// The rows of `table` a transaction holds a row lock on, by key.
async fn locked(database: &TestDatabase, table: &str) -> Vec<i64> {
    database
        .query(&format!(
            "select r.id from pgrowlocks('px.{table}') l \
             join px.{table} r on r.ctid = l.locked_row order by r.id"
        ))
        .await
        .into_iter()
        .filter_map(|row| row.into_iter().next().flatten())
        .map(|id| id.parse().unwrap())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stream_s_lookahead_root_contributes_no_key_to_what_its_page_includes() {
    let database = database().await;
    let db = scope(&database, 2).await;
    let locked = db
        .transact(async |tx| {
            let mut orders = tx
                .stream(Order::all().include(OrderFields::items))
                .page_size(1);
            orders.try_next().await?;
            let first = locked(&database, "st_item").await;
            orders.try_next().await?;
            Ok::<_, AppError>((first, locked(&database, "st_item").await))
        })
        .await
        .unwrap();
    assert_eq!(
        locked,
        (vec![10, 11], vec![10, 11, 20]),
        "order 2's item 20 is read by the page that keeps order 2"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn every_reader_streams_and_a_writable_one_flushes_each_page_under_either_preference() {
    let database = database().await;
    let db = scope(&database, 2).await;
    let read_only = db
        .read_only(async |tx| {
            let mut items = tx.stream(Item::all()).page_size(2);
            let mut keys = Vec::new();
            while let Some(item) = items.try_next().await? {
                keys.push(item.id);
            }
            Ok::<_, AppError>((keys, locked(&database, "st_item").await))
        })
        .await
        .unwrap();
    assert_eq!(read_only, (vec![10, 11, 20, 30, 50], vec![]));

    for (preference, id) in [(Concurrency::Optimistic, 6), (Concurrency::Locking, 7)] {
        assert_eq!(
            streamed_around_insert(&db.with_concurrency_preference(preference), id).await,
            (1..=id).collect::<Vec<_>>(),
            "a page sees what was written before it under {preference:?}"
        );
    }
}

/// The order keys a transaction of `db` streams two to a page, inserting
/// order `id` once it has read order 2.
async fn streamed_around_insert(db: &ScopedDatabase, id: i64) -> Vec<i64> {
    db.transact(async |tx| {
        let mut orders = tx.stream(Order::all()).page_size(2);
        let mut keys = Vec::new();
        while let Some(order) = orders.try_next().await? {
            keys.push(order.id);
            if order.id == 2 {
                tx.insert(Order { id, region: None }).await?;
            }
        }
        Ok::<_, AppError>(keys)
    })
    .await
    .unwrap()
}

/// The keys of the rows of `table` locked after each of the first three
/// roots `stream` delivers, a page of one root apart.
async fn locked_per_root<T: Entity>(
    database: &TestDatabase,
    table: &str,
    mut stream: SnapshotStream<'_, T>,
) -> Result<Vec<Vec<i64>>, Error> {
    let mut locks = Vec::new();
    for _ in 0..3 {
        stream.try_next().await?;
        locks.push(locked(database, table).await);
    }
    Ok(locks)
}

#[tokio::test(flavor = "multi_thread")]
async fn each_page_of_a_locking_stream_locks_its_roots_and_lookahead_and_nothing_past_them() {
    let database = database().await;
    let db = scope(&database, 2).await;
    let unversioned = db
        .transact(async |tx| {
            let items = tx.stream(Item::all()).page_size(1);
            Ok::<_, AppError>(locked_per_root(&database, "st_item", items).await?)
        })
        .await
        .unwrap();
    assert_eq!(
        unversioned,
        [vec![10, 11], vec![10, 11, 20], vec![10, 11, 20, 30]],
        "an unversioned root locks under the default preference, its first page in one \
         select and each later page through the two branches of its seek"
    );

    let locking = db.with_concurrency_preference(Concurrency::Locking);
    let versioned = locking
        .transact(async |tx| {
            let orders = tx.stream(Order::all()).page_size(1);
            Ok::<_, AppError>(locked_per_root(&database, "st_order", orders).await?)
        })
        .await
        .unwrap();
    assert_eq!(
        versioned,
        [vec![1, 2], vec![1, 2, 3], vec![1, 2, 3, 4]],
        "a versioned root locks under Locking"
    );
    let descending = locking
        .transact(async |tx| {
            let orders = tx
                .stream(Order::all().order_by(|o| o.id.desc()))
                .page_size(1);
            Ok::<_, AppError>(locked_per_root(&database, "st_order", orders).await?)
        })
        .await
        .unwrap();
    assert_eq!(
        descending,
        [vec![4, 5], vec![3, 4, 5], vec![2, 3, 4, 5]],
        "a seek of one branch locks in its one select"
    );
    let optimistic = db
        .transact(async |tx| {
            let orders = tx.stream(Order::all()).page_size(1);
            Ok::<_, AppError>(locked_per_root(&database, "st_order", orders).await?)
        })
        .await
        .unwrap();
    assert_eq!(optimistic, [vec![], vec![], vec![]]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stream_delivers_the_roots_before_two_tied_roots_then_refuses_once() {
    let database = database().await;
    let db = scope(&database, 2).await;
    database
        .query(
            "alter table px.st_order drop constraint st_order_pkey; \
             insert into px.st_order (id, region, version) values (4, 'north', 1)",
        )
        .await;
    let (keys, ended) = drained(db.stream(Order::all()).page_size(2), &db).await;
    assert_eq!(keys, [1, 2, 3], "the tie spans the second page's lookahead");
    let refusal = ended.unwrap_err();
    assert_eq!(
        (refusal.kind(), refusal.code()),
        (
            ErrorKind::InvalidData,
            "snapshot-stream-continuation-order-not-total"
        )
    );
    let (keys, ended) = drained(db.stream(Order::all()).page_size(9), &db).await;
    assert_eq!(keys, [1, 2, 3], "a tie inside one page");
    assert_eq!(refused(ended).0, ErrorKind::InvalidData);
    let (keys, ended) = drained(db.stream(Order::all()).page_size(3), &db).await;
    assert_eq!(keys, [1, 2, 3], "a tie starting at a page's first root");
    assert_eq!(refused(ended).0, ErrorKind::InvalidData);
}

/// Holds an exclusive lock on the order table in the control session, so
/// that any later read of it outside a transaction holding it waits.
async fn lock_orders(database: &TestDatabase) {
    database
        .query("begin; lock table px.st_order in access exclusive mode")
        .await;
}

/// Waits until no session waits on a lock, failing the test after ten
/// seconds.
async fn no_waiting_statement(database: &TestDatabase) {
    for _ in 0..200 {
        let waiting = database
            .query(
                "select count(*) from pg_stat_activity \
                 where datname = current_database() and wait_event_type = 'Lock'",
            )
            .await;
        if waiting[0][0].as_deref() == Some("0") {
            return;
        }
        sleep(Duration::from_millis(50)).await;
    }
    panic!("the abandoned statement was never cancelled");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_try_next_dropped_mid_page_cancels_it_and_the_next_call_reports_it_once() {
    let database = database().await;
    let db = scope(&database, 2).await;
    let mut orders = db.stream(Order::all()).page_size(1);
    assert_eq!(orders.try_next().await.unwrap().unwrap().id, 1);
    lock_orders(&database).await;
    assert!(
        timeout(Duration::from_millis(200), orders.try_next())
            .await
            .is_err()
    );
    no_waiting_statement(&database).await;
    database.query("rollback").await;
    assert!(format!("{orders:?}").contains("\"abandoned\""));
    assert_eq!(
        refused(orders.try_next().await),
        (ErrorKind::Usage, "stream-abandoned")
    );
    assert!(matches!(orders.try_next().await, Ok(None)));
    assert_eq!(db.find(Order::all()).await.unwrap().len(), 5);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_try_next_dropped_mid_page_in_a_transaction_also_makes_it_rollback_only() {
    let database = database().await;
    let db = scope(&database, 2).await;
    database
        .query("begin; insert into px.st_order (id, region, version) values (6, null, 1)")
        .await;
    let outcome = db
        .transact(async |tx| {
            let mut orders = tx.stream(Order::all()).page_size(1);
            assert_eq!(orders.try_next().await?.unwrap().id, 1);
            tx.insert(Order {
                id: 6,
                region: None,
            })
            .await?;
            assert!(
                timeout(Duration::from_millis(200), orders.try_next())
                    .await
                    .is_err(),
                "the next page's flush waits on the uncommitted key"
            );
            database.query("rollback").await;
            assert_eq!(
                refused(orders.try_next().await),
                (ErrorKind::Usage, "stream-abandoned")
            );
            assert!(matches!(orders.try_next().await, Ok(None)));
            let later = tx.find(Order::all()).await.unwrap_err();
            assert_eq!(later.code(), "attempt-rollback-only");
            Ok::<_, AppError>(())
        })
        .await;
    assert_eq!(
        app_failure(outcome),
        (ErrorKind::Usage, "attempt-rollback-only")
    );
    assert_eq!(db.find(Order::all()).await.unwrap().len(), 5);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dropped_poll_leaves_its_page_in_flight_for_the_next_poll() {
    let database = database().await;
    let db = scope(&database, 2).await;
    let mut orders = db.stream(Order::all()).page_size(1);
    assert_eq!(orders.next().await.unwrap().unwrap().id, 1);
    lock_orders(&database).await;
    assert!(
        timeout(Duration::from_millis(200), orders.next())
            .await
            .is_err()
    );
    assert!(format!("{orders:?}").contains("\"reading\""));
    database.query("rollback").await;
    assert_eq!(
        orders.next().await.unwrap().unwrap().id,
        2,
        "the page in flight answers the next poll"
    );
    assert_eq!(orders.try_next().await.unwrap().unwrap().id, 3);
    let rest: Vec<i64> = orders
        .map(|order| order.unwrap().id)
        .collect::<Vec<_>>()
        .await;
    assert_eq!(rest, [4, 5]);
}
