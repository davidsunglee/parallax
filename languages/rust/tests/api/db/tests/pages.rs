//! One page of a read: the roots at a counted position of the Continuation
//! Order, whether another root follows them, and what they include.

mod common;

use common::{AppError, failure};
use parallax::prelude::*;
use parallax::{Concurrency, Database, ErrorKind, Node, ScopedDatabase, SnapshotPage, Value, Wire};
use parallax_fixture_db::{PINNED_POSTGRES, TestDatabase, provisioner};
use parallax_postgres::PostgresBinding;

#[derive(Entity, Debug)]
#[parallax(table = "pg_order", optimistic_locking(version: i32))]
#[parallax(one_to_many(items: Item, join(id = order_id), order_by(id)))]
pub struct Order {
    #[parallax(primary_key)]
    pub id: i64,
    pub region: Option<String>,
}

/// No version member: a writable transaction's read of it takes a shared
/// row lock.
#[derive(Entity, Debug)]
#[parallax(table = "pg_item")]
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

/// Orders 1 to 5 in the regions east, none, west, none and east. Order 1
/// holds items 10 and 11, orders 2, 3 and 5 hold one item each, and order 4
/// holds none.
async fn orders() -> (TestDatabase, ScopedDatabase) {
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    let binding = PostgresBinding::default().default_schema("px");
    database
        .create_tables(model().domain_model(), binding.clone())
        .await;
    database
        .query(
            "create extension if not exists pgrowlocks; \
             insert into px.pg_order (id, region, version) values \
             (1, 'east', 1), (2, null, 1), (3, 'west', 1), (4, null, 1), (5, 'east', 1); \
             insert into px.pg_item (id, order_id) values \
             (10, 1), (11, 1), (20, 2), (30, 3), (50, 5)",
        )
        .await;
    let db = Database::connect(common::adapter(&database), model(), binding)
        .await
        .unwrap()
        .using_database_login();
    (database, db)
}

/// The page's order keys, and whether another root follows it.
fn keys(page: &SnapshotPage<Order>) -> (Vec<i64>, bool) {
    (page.iter().map(|order| order.id).collect(), page.has_next())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_slices_the_primary_key_order_and_says_whether_a_root_follows() {
    let (_database, db) = orders().await;
    let page =
        async |size, offset| keys(&db.page(Order::all(), size).offset(offset).await.unwrap());
    assert_eq!(page(2, 0).await, (vec![1, 2], true));
    assert_eq!(page(2, 2).await, (vec![3, 4], true));
    assert_eq!(page(2, 4).await, (vec![5], false));
    assert_eq!(page(5, 0).await, (vec![1, 2, 3, 4, 5], false));
    assert_eq!(page(2, 9).await, (vec![], false));
    let first = db.page(Order::all(), 2).await.unwrap();
    assert_eq!(
        keys(&first),
        (vec![1, 2], true),
        "a page starts at the first root"
    );
    let whole = db.find(Order::all()).await.unwrap();
    assert_eq!(first.edition(), whole.edition());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_is_a_frozen_list_of_its_roots() {
    let (_database, db) = orders().await;
    let page = db.page(Order::all(), 2).offset(1).await.unwrap();
    let copy = page.clone();
    drop(page);
    assert_eq!((copy.len(), copy.is_empty()), (2, false));
    assert_eq!(copy.get(1).map(|order| order.id), Some(3));
    assert!(copy.get(2).is_none());
    let looped: Vec<i64> = (&copy).into_iter().map(|order| order.id).collect();
    assert_eq!(looped, [2, 3]);
    let printed = format!("{copy:?}");
    assert!(
        printed.starts_with("SnapshotPage { entity: ")
            && printed.contains("len: 2, has_next: true"),
        "{printed}"
    );
    let empty = db.page(Order::all(), 2).offset(5).await.unwrap();
    assert!(empty.is_empty() && empty.first().is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_orders_by_its_sort_keys_and_null_placement_before_the_primary_key() {
    let (_database, db) = orders().await;
    let last = db
        .page(Order::all().order_by(|o| o.region.asc()), 3)
        .offset(1)
        .await
        .unwrap();
    assert_eq!(keys(&last), (vec![5, 3, 2], true));
    let first = db
        .page(Order::all().order_by(|o| o.region.asc().nulls_first()), 2)
        .offset(1)
        .await
        .unwrap();
    assert_eq!(keys(&first), (vec![4, 1], true));
    let descending = db
        .page(Order::all().order_by(|o| o.id.desc()), 2)
        .await
        .unwrap();
    assert_eq!(keys(&descending), (vec![5, 4], true));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cap_bounds_every_page_and_leaves_none_after_it() {
    let (_database, db) = orders().await;
    let page = async |size, offset| {
        keys(
            &db.page(Order::all().limit(3), size)
                .offset(offset)
                .await
                .unwrap(),
        )
    };
    assert_eq!(page(2, 0).await, (vec![1, 2], true));
    assert_eq!(page(2, 2).await, (vec![3], false));
    assert_eq!(page(3, 0).await, (vec![1, 2, 3], false));
    assert_eq!(page(2, 3).await, (vec![], false));
    assert_eq!(page(2, 7).await, (vec![], false));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_of_no_roots_is_refused() {
    let (_database, db) = orders().await;
    assert_eq!(
        failure(db.page(Order::all(), 0).await),
        (ErrorKind::Usage, "query-clause-invalid")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_delivers_roots_tied_where_storage_lost_its_key_constraint() {
    let (database, db) = orders().await;
    database
        .query(
            "alter table px.pg_order drop constraint pg_order_pkey; \
             insert into px.pg_order (id, region, version) values (2, 'north', 1)",
        )
        .await;
    let page = db.page(Order::all(), 3).await.unwrap();
    assert_eq!(keys(&page), (vec![1, 2, 2], true));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_includes_for_its_roots_and_its_nodes_outlive_it() {
    let (_database, db) = orders().await;
    let page = db
        .page(Order::all().include(OrderFields::items), 2)
        .await
        .unwrap();
    let first: Node<Order> = page.first().unwrap();
    drop(page);
    let items: Vec<i64> = first.items().unwrap().iter().map(|item| item.id).collect();
    assert_eq!(items, [10, 11]);
    let wire = first.to_wire();
    assert_eq!(wire.get("id"), Some(&Value::Int64(1)));
    assert!(wire.member("items").is_some());

    let wire = db.page(Wire::query("Order"), 2).offset(3).await.unwrap();
    let wire_keys: Vec<_> = wire
        .iter()
        .map(|node| node.to_wire().get("id").cloned())
        .collect();
    assert_eq!(wire_keys, [Some(Value::Int64(4)), Some(Value::Int64(5))]);
    assert!(!wire.has_next());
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
async fn a_page_s_lookahead_root_contributes_no_key_to_what_its_roots_include() {
    let (database, db) = orders().await;
    let (page, locked) = db
        .transact(async |tx| {
            let page = tx.page(Order::all().include(OrderFields::items), 1).await?;
            Ok::<_, AppError>((keys(&page), locked(&database, "pg_item").await))
        })
        .await
        .unwrap();
    assert_eq!(page, (vec![1], true));
    assert_eq!(locked, [10, 11], "order 2's item 20 is never read");
}

#[tokio::test(flavor = "multi_thread")]
async fn every_reader_reads_a_page_and_a_locking_one_locks_the_roots_it_selects_and_no_skipped_one()
{
    let (database, db) = orders().await;
    let read_only = db
        .read_only(async |tx| {
            let page = tx.page(Item::all(), 2).await?;
            Ok::<_, AppError>((
                page.iter().map(|item| item.id).collect::<Vec<_>>(),
                page.has_next(),
                locked(&database, "pg_item").await,
            ))
        })
        .await
        .unwrap();
    assert_eq!(read_only, (vec![10, 11], true, vec![]));
    let optimistic = db
        .transact(async |tx| {
            let page = tx.page(Order::all(), 2).offset(3).await?;
            Ok::<_, AppError>((keys(&page), locked(&database, "pg_order").await))
        })
        .await
        .unwrap();
    assert_eq!(
        optimistic,
        ((vec![4, 5], false), vec![]),
        "a versioned root read optimistically takes no lock"
    );

    let unversioned = db
        .transact(async |tx| {
            let page = tx.page(Item::all(), 2).offset(1).await?;
            let read = page.iter().map(|item| item.id).collect::<Vec<_>>();
            let locked = locked(&database, "pg_item").await;
            let item = page.first().unwrap();
            tx.amend(item.edit(|item| item.order_id.set(2))).await?;
            Ok::<_, AppError>((read, page.has_next(), locked))
        })
        .await
        .unwrap();
    assert_eq!(
        unversioned,
        (vec![11, 20], true, vec![11, 20, 30]),
        "an unversioned root locks its roots and the lookahead, never the item the offset \
         skipped, and the lock backs a write of a root it delivered"
    );
    let moved = db
        .find(Item::filter(|item| item.order_id.eq(2)).order_by(|item| item.id.asc()))
        .await
        .unwrap();
    assert_eq!(
        moved.iter().map(|item| item.id).collect::<Vec<_>>(),
        [11, 20]
    );

    let versioned_under_locking = db
        .with_concurrency_preference(Concurrency::Locking)
        .transact(async |tx| {
            let page = tx.page(Order::all(), 2).offset(1).await?;
            Ok::<_, AppError>((keys(&page), locked(&database, "pg_order").await))
        })
        .await
        .unwrap();
    assert_eq!(
        versioned_under_locking,
        ((vec![2, 3], true), vec![2, 3, 4]),
        "a versioned root read under Locking locks as an unversioned one does"
    );
    assert_eq!(locked(&database, "pg_order").await, Vec::<i64>::new());
}
