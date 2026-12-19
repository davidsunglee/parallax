//! Stored data the model does not admit, written past the framework: each
//! root that reaches it is classified, in both representations and views,
//! whichever delivery reads it. A stream delivers the roots before the
//! first root that fails, then that root's failure; an eager read or a page
//! refuses whole.

mod common;

use common::{
    AppError, Item, ItemFields, ItemRelationships, Order, OrderFields, TestDatabase, adapter,
    app_failure, binding, drained, drained_checked, failure, order_database, order_scope,
    retype_column, store_literal, store_null,
};
use parallax::prelude::*;
use parallax::{
    Concurrency, Database, Error, ErrorKind, InvalidRoot, Node, RejectedValue, ScopedDatabase,
    Timestamp, TypedQuery, Value, Version, Wire, WireQuery,
};
use parallax_fixture_db::{PINNED_POSTGRES, provisioner};
use serde_json::json;

/// What each issue of an invalid root says: its code, entity, field and
/// key.
type Issues = Vec<(&'static str, String, Option<String>, Option<Vec<Value>>)>;

fn issues(invalid: &InvalidRoot) -> Issues {
    invalid
        .issues()
        .iter()
        .map(|issue| {
            (
                issue.code(),
                issue.entity().to_string(),
                issue.field().map(str::to_owned),
                issue.key().map(<[Value]>::to_vec),
            )
        })
        .collect()
}

/// Each root's id, or what the issues of the invalid root in its place say.
fn outcomes<N>(
    roots: impl IntoIterator<Item = Result<N, InvalidRoot>>,
    id: impl Fn(&N) -> i64,
) -> Vec<Result<i64, Issues>> {
    roots
        .into_iter()
        .map(|root| root.as_ref().map(&id).map_err(issues))
        .collect()
}

/// An invalid root's ordinal, and its object's entity and key values.
type Located = (u64, Option<(String, Vec<Value>)>);

fn located(invalid: &InvalidRoot) -> Located {
    let key = invalid
        .object_key()
        .map(|key| (key.entity().to_string(), key.values().to_vec()));
    (invalid.ordinal(), key)
}

/// Where each invalid root among `roots` stands.
fn each_located<'r, N: 'r>(
    roots: impl IntoIterator<Item = &'r Result<N, InvalidRoot>>,
) -> Vec<Located> {
    roots
        .into_iter()
        .filter_map(|root| root.as_ref().err().map(located))
        .collect()
}

/// The root at `ordinal` whose object is `entity`'s of key `id`.
fn keyed(ordinal: u64, entity: &str, id: i64) -> Located {
    (ordinal, Some((entity.to_owned(), vec![Value::Int64(id)])))
}

/// The ids of every item, through `?` on each root of a checked find.
async fn checked_item_ids(db: &ScopedDatabase) -> Result<Vec<i64>, Error> {
    let checked = db.find(items()).checked().await?;
    checked.iter().map(|root| Ok(root?.id)).collect()
}

fn typed_id(item: &Node<Item>) -> i64 {
    item.id
}

fn wire_id(node: &Node<Wire>) -> i64 {
    match node.to_wire().get("id") {
        Some(Value::Int64(id)) => *id,
        other => panic!("an item's id is an Int64, not {other:?}"),
    }
}

fn items() -> TypedQuery<Item> {
    Item::all().order_by(|i| i.id.asc())
}

/// Every item in key order, with what each relationship of `includes`
/// reaches.
fn wire_items(includes: &[&str]) -> WireQuery {
    let includes: Vec<_> = includes
        .iter()
        .map(|relationship| json!({ "segments": [{ "rel": relationship }] }))
        .collect();
    serde_json::from_value(json!({
        "target": "Item",
        "predicate": { "true": {} },
        "orderBy": [{ "attr": "Item.id" }],
        "includes": includes,
    }))
    .unwrap()
}

fn issue(code: &'static str, entity: &str, field: &str, key: Option<i64>) -> Issues {
    vec![(
        code,
        entity.to_owned(),
        Some(field.to_owned()),
        key.map(|key| vec![Value::Int64(key)]),
    )]
}

/// A database whose item 20 holds a null in its required `order_id`.
async fn item_20_holding_a_null() -> TestDatabase {
    let database = order_database().await;
    store_null(&database, "items", "order_id", 20).await;
    database
}

#[tokio::test(flavor = "multi_thread")]
async fn a_root_holding_a_required_null_is_classified_between_valid_roots_in_every_delivery() {
    let database = item_20_holding_a_null().await;
    let db = order_scope(&database, 1).await;
    let null = issue("stored-data-attribute-null", "Item", "orderId", Some(20));
    let expected = vec![Ok(10), Ok(11), Err(null), Ok(30), Ok(50)];
    let refused = Some((ErrorKind::InvalidData, "stored-data-attribute-null"));

    let checked = db.find(items()).checked().await.unwrap();
    assert_eq!(outcomes(&checked, typed_id), expected);
    let invalid = checked.get(2).unwrap().unwrap_err();
    assert_eq!(
        invalid.issues()[0].rejected_value(),
        Some(RejectedValue::Scalar(&Value::Null))
    );
    assert_eq!(
        invalid.to_string(),
        "Item [Int64(20)]: the field orderId holds a null, which it does not admit"
    );
    let item_20 = || keyed(2, "Item", 20);
    assert_eq!(
        (
            located(&invalid),
            invalid.version(),
            invalid.milestone_pin()
        ),
        (item_20(), None, None)
    );
    let wire = db.find(wire_items(&[])).checked().await.unwrap();
    assert_eq!(outcomes(&wire, wire_id), expected);
    assert_eq!(each_located(&wire.iter().collect::<Vec<_>>()), [item_20()]);
    assert_eq!(Some(failure(db.find(items()).await)), refused);
    assert_eq!(Some(failure(db.find(wire_items(&[])).await)), refused);
    let unchecked = db.find(items()).await.unwrap_err();
    assert_eq!(unchecked.as_invalid_root().map(located), Some(item_20()));
    let converted = checked_item_ids(&db).await.unwrap_err();
    assert_eq!(
        (
            converted.kind(),
            converted.code(),
            converted.as_invalid_root().map(located)
        ),
        (
            ErrorKind::InvalidData,
            "stored-data-attribute-null",
            Some(item_20())
        ),
        "`?` keeps the root it converts"
    );
    assert_eq!(converted.to_string(), unchecked.to_string());
    let edition = checked.edition();
    assert_eq!(
        (converted.edition(), unchecked.edition()),
        (Some(edition), Some(edition)),
        "a root refused after its read reports the edition the read was served under"
    );
    assert!(
        db.find(Item::filter(|i| i.id.eq(99)))
            .one()
            .await
            .unwrap_err()
            .as_invalid_root()
            .is_none(),
        "no other error carries an invalid root"
    );

    let page = db.page(items(), 5).checked().await.unwrap();
    assert_eq!(
        (outcomes(page.iter(), typed_id), page.has_next()),
        (expected.clone(), false)
    );
    let page = db.page(wire_items(&[]), 5).checked().await.unwrap();
    assert_eq!(outcomes(page.iter(), wire_id), expected);
    assert_eq!(Some(failure(db.page(items(), 5).await)), refused);
    assert_eq!(Some(failure(db.page(wire_items(&[]), 5).await)), refused);

    for size in [2, 9] {
        let (roots, ended) = drained(&mut db.stream(items()).page_size(size)).await;
        let stopped = ended.as_ref().and_then(Error::as_invalid_root).map(located);
        assert_eq!(stopped, Some(item_20()), "pages of {size}");
        assert_eq!(ended.as_ref().and_then(Error::edition), Some(edition));
        let ended = ended.map(|error| (error.kind(), error.code()));
        let ids: Vec<i64> = roots.iter().map(typed_id).collect();
        assert_eq!((ids, ended), (vec![10, 11], refused), "pages of {size}");
        let (roots, ended) = drained(&mut db.stream(wire_items(&[])).page_size(size)).await;
        let ended = ended.map(|error| (error.kind(), error.code()));
        let ids: Vec<i64> = roots.iter().map(wire_id).collect();
        assert_eq!((ids, ended), (vec![10, 11], refused), "pages of {size}");

        let checked = db.stream(items()).page_size(size).checked();
        let (roots, ended) = drained_checked(&mut { checked }).await;
        assert_eq!(each_located(&roots), [item_20()], "pages of {size}");
        assert_eq!(
            (outcomes(roots, typed_id), ended.is_none()),
            (expected.clone(), true)
        );
        let checked = db.stream(wire_items(&[])).page_size(size).checked();
        let (roots, ended) = drained_checked(&mut { checked }).await;
        assert_eq!(each_located(&roots), [item_20()], "pages of {size}");
        assert_eq!(
            (outcomes(roots, wire_id), ended.is_none()),
            (expected.clone(), true)
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_included_object_s_issue_classifies_every_root_reaching_it_with_its_own_evidence() {
    let database = order_database().await;
    store_null(&database, "orders", "version", 1).await;
    let db = order_scope(&database, 1).await;
    let order = || {
        Err(issue(
            "stored-data-attribute-null",
            "Order",
            "version",
            Some(1),
        ))
    };
    let expected = vec![order(), order(), Ok(20), Ok(30), Ok(50)];

    let typed = db
        .find(items().include(ItemFields::order))
        .checked()
        .await
        .unwrap();
    assert_eq!(outcomes(&typed, typed_id), expected);
    let reached: Vec<Option<i64>> = typed
        .iter()
        .flatten()
        .map(|item| item.order().unwrap().map(|order| order.id))
        .collect();
    assert_eq!(reached, [Some(2), Some(3), Some(5)]);
    let roots_keyed = [keyed(0, "Item", 10), keyed(1, "Item", 11)];
    assert_eq!(
        each_located(&typed.iter().collect::<Vec<_>>()),
        roots_keyed,
        "an included object's issue leaves each root its own key"
    );
    let wire = db
        .find(wire_items(&["Item.order"]))
        .checked()
        .await
        .unwrap();
    assert_eq!(outcomes(&wire, wire_id), expected);
    assert_eq!(each_located(&wire.iter().collect::<Vec<_>>()), roots_keyed);
    assert_eq!(
        failure(db.find(items().include(ItemFields::order)).await),
        (ErrorKind::InvalidData, "stored-data-attribute-null")
    );

    let stream = db.stream(items().include(ItemFields::order)).page_size(9);
    let (roots, ended) = drained(&mut { stream }).await;
    let ended = ended.map(|error| error.code());
    assert_eq!(
        (roots.len(), ended),
        (0, Some("stored-data-attribute-null"))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_primary_key_the_model_does_not_admit_classifies_its_root_with_no_key() {
    let database = order_database().await;
    database
        .query("alter table px.items drop constraint items_pkey")
        .await;
    store_null(&database, "items", "id", 30).await;
    let db = order_scope(&database, 1).await;
    let null = || Err(issue("stored-data-primary-key-null", "Item", "id", None));
    let checked = db.find(items()).checked().await.unwrap();
    assert_eq!(
        outcomes(&checked, typed_id),
        [Ok(10), Ok(11), Ok(20), Ok(50), null()],
        "a null sorts last"
    );
    let invalid = checked.get(4).unwrap().unwrap_err();
    assert_eq!(
        invalid.issues()[0].rejected_value(),
        Some(RejectedValue::Scalar(&Value::Null))
    );
    assert_eq!(located(&invalid), (4, None));

    retype_column(&database, "items", "id", "text").await;
    let db = order_scope(&database, 1).await;
    let undecodable = || {
        Err(issue(
            "stored-data-primary-key-undecodable",
            "Item",
            "id",
            None,
        ))
    };
    // The provider reads no cell of a text column as an integer, a null
    // among them.
    let expected: Vec<_> = std::iter::repeat_with(undecodable).take(5).collect();
    let checked = db.find(items()).checked().await.unwrap();
    assert_eq!(outcomes(&checked, typed_id), expected);
    let invalid = checked.get(0).unwrap().unwrap_err();
    assert_eq!(invalid.issues()[0].rejected_value(), None);
    assert_eq!(located(&invalid), (0, None));
    let wire = db.find(wire_items(&[])).checked().await.unwrap();
    assert_eq!(outcomes(&wire, wire_id), expected);
    assert_eq!(
        failure(db.find(items()).await),
        (
            ErrorKind::InvalidData,
            "stored-data-primary-key-undecodable"
        )
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_versioned_root_reaching_a_keyless_item_keeps_its_own_key_and_version() {
    let database = order_database().await;
    database
        .query("alter table px.items drop constraint items_pkey")
        .await;
    store_null(&database, "items", "id", 30).await;
    let db = order_scope(&database, 1).await;
    let orders = || {
        Order::all()
            .order_by(|o| o.id.asc())
            .include(OrderFields::items)
    };
    let checked = db.find(orders()).checked().await.unwrap();
    let roots: Vec<_> = checked.iter().collect();
    let order_3 = || keyed(2, "Order", 3);
    assert_eq!(each_located(&roots), [order_3()]);
    let invalid = roots[2].as_ref().unwrap_err();
    let version: Version = "1".parse().unwrap();
    assert_eq!(
        (invalid.version(), invalid.milestone_pin()),
        (Some(version), None)
    );
    assert_eq!(
        issues(invalid),
        issue("stored-data-primary-key-null", "Item", "id", None),
        "the issue names the item, which decoded no key"
    );
    let unchecked = db.find(orders()).await.unwrap_err();
    let refused = unchecked.as_invalid_root().unwrap();
    assert_eq!(
        (located(refused), refused.version()),
        (order_3(), Some(version))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_neither_classifies_nor_publishes_its_lookahead_root() {
    let database = item_20_holding_a_null().await;
    let db = order_scope(&database, 1).await;
    let page = db.page(items(), 2).await.unwrap();
    let ids: Vec<i64> = page.iter().map(|item| item.id).collect();
    assert_eq!((ids, page.has_next()), (vec![10, 11], true));
    let checked = db.page(items(), 2).checked().await.unwrap();
    assert_eq!(
        (outcomes(checked.iter(), typed_id), checked.has_next()),
        (vec![Ok(10), Ok(11)], true)
    );
    let wire = db.page(wire_items(&[]), 2).checked().await.unwrap();
    assert_eq!(
        (outcomes(wire.iter(), wire_id), wire.has_next()),
        (vec![Ok(10), Ok(11)], true)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_write_acquiring_a_row_the_model_does_not_admit_refuses_as_reading_it_does() {
    let database = order_database().await;
    store_null(&database, "orders", "version", 1).await;
    let db = order_scope(&database, 1)
        .await
        .with_concurrency_preference(Concurrency::Locking);
    let version: Version = "1".parse().unwrap();
    let written = db
        .transact(async |tx| {
            tx.amend(Order::if_version(1, version).edit(|o| o.region.set("north")))
                .await?;
            Ok::<_, AppError>(())
        })
        .await;
    let refused = (ErrorKind::InvalidData, "stored-data-attribute-null");
    assert_eq!(app_failure(written), refused);
    assert_eq!(
        failure(db.find(Order::filter(|o| o.id.eq(1))).await),
        refused
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_valid_root_delivered_beside_an_invalid_one_backs_a_write() {
    let database = item_20_holding_a_null().await;
    let db = order_scope(&database, 1).await;
    db.transact(async |tx| {
        let checked = tx.find(items()).checked().await?;
        let Some(Ok(item)) = checked.get(3) else {
            return Err(AppError::Declined);
        };
        tx.amend(item.edit(|i| i.order_id.set(3))).await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    let moved = db.find(Item::filter(|i| i.id.eq(30))).one().await.unwrap();
    assert_eq!(moved.order_id, 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_object_no_root_reaches_affects_no_root() {
    let database = order_database().await;
    database
        .query(
            "alter table px.orders drop constraint orders_pkey; \
             alter table px.orders alter column version drop not null; \
             insert into px.orders (id, region, version) values (1, 'north', null)",
        )
        .await;
    let db = order_scope(&database, 1).await;
    let items = db.find(items().include(ItemFields::order)).await.unwrap();
    let regions: Vec<Option<String>> = items
        .iter()
        .map(|item| item.order().unwrap().and_then(|order| order.region.clone()))
        .collect();
    assert_eq!(
        regions,
        [
            Some("east".to_owned()),
            Some("east".to_owned()),
            None,
            Some("west".to_owned()),
            Some("east".to_owned()),
        ],
        "a to-one relationship reaches the first of order 1's rows"
    );
}

/// An event at an instant, which a stream orders by.
#[derive(Entity, Debug)]
#[parallax(table = "events")]
pub struct Event {
    #[parallax(primary_key)]
    pub id: i64,
    pub at: Timestamp,
}

fn event_model() -> TypedModel {
    TypedModel::builder().entity::<Event>().build().unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stream_seeks_past_a_coordinate_it_cannot_read_as_its_field_s_type() {
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    database
        .create_tables(event_model().domain_model(), binding())
        .await;
    database
        .query(
            "insert into px.events (id, at) values (1, '2024-01-01T00:00:00Z'), \
             (2, '2024-01-02T00:00:00Z'), (3, '2024-01-03T00:00:00Z'), \
             (4, '2024-01-04T00:00:00Z')",
        )
        .await;
    store_literal(&database, "events", "at", 3, "'infinity'").await;
    let db = scope_of(&database, event_model()).await;
    let by_instant = || Event::all().order_by(|e| e.at.asc());
    let event_id = |event: &Node<Event>| event.id;
    let checked = db.find(by_instant()).checked().await.unwrap();
    let undecodable = issue("stored-data-leaf-undecodable", "Event", "at", Some(3));
    let expected = vec![Ok(1), Ok(2), Ok(4), Err(undecodable)];
    assert_eq!(outcomes(&checked, event_id), expected);
    let refused = Some((ErrorKind::InvalidData, "stored-data-leaf-undecodable"));
    for size in [1, 3, 9] {
        let (roots, ended) = drained(&mut db.stream(by_instant()).page_size(size)).await;
        let ids: Vec<i64> = roots.iter().map(event_id).collect();
        assert_eq!(
            (ids, ending(ended)),
            (vec![1, 2, 4], refused),
            "pages of {size}"
        );
        let checked = db.stream(by_instant()).page_size(size).checked();
        let (roots, ended) = drained_checked(&mut { checked }).await;
        assert_eq!(
            (outcomes(roots, event_id), ending(ended)),
            (expected.clone(), None),
            "pages of {size}"
        );
    }
}

async fn scope_of(database: &TestDatabase, model: TypedModel) -> ScopedDatabase {
    Database::connect(adapter(database), model, binding())
        .await
        .unwrap()
        .using_database_login()
}

/// A basket holding entries and stickers. An entry's read of its basket's
/// entries reads each entry a second time.
#[derive(Entity, Debug)]
#[parallax(table = "baskets")]
#[parallax(one_to_many(entries: Entry, join(id = basket_id), order_by(id)))]
#[parallax(one_to_many(stickers: Sticker, join(id = basket_id), order_by(id)))]
pub struct Basket {
    #[parallax(primary_key)]
    pub id: i64,
    pub name: String,
}

#[derive(Entity, Debug)]
#[parallax(table = "entries")]
#[parallax(reverse_of(basket: Basket.entries))]
pub struct Entry {
    #[parallax(primary_key)]
    pub id: i64,
    pub basket_id: i64,
    pub label: String,
}

#[derive(Entity, Debug)]
#[parallax(table = "stickers", strategy = table_per_hierarchy, tag(column = "kind"))]
#[parallax(variants(Star))]
pub struct Sticker {
    #[parallax(primary_key)]
    pub id: i64,
    pub basket_id: i64,
}

#[derive(Entity, Debug)]
#[parallax(tag_value = "star")]
pub struct Star {
    #[parallax(parent)]
    pub sticker: Sticker,
}

fn basket_model() -> TypedModel {
    TypedModel::builder()
        .entity::<Basket>()
        .entity::<Entry>()
        .entity::<Sticker>()
        .entity::<Star>()
        .build()
        .unwrap()
}

/// Baskets 1, 2, 3 and 5, and entries 10 and 11 in basket 1, 20, 30 and 50
/// in the others. The entries table is a view whose entry 30 holds a label
/// no two statements read alike, so a read that fetches entry 30 twice
/// observes unequal stored values for it.
async fn basket_database() -> TestDatabase {
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    database
        .create_tables(basket_model().domain_model(), binding())
        .await;
    database
        .query(
            "insert into px.baskets (id, name) values (1, 'a'), (2, 'b'), (3, 'c'), (5, 'e'); \
             insert into px.entries (id, basket_id, label) values \
             (10, 1, 'x'), (11, 1, 'x'), (20, 2, 'x'), (30, 3, 'x'), (50, 5, 'x'); \
             alter table px.entries rename to entry_rows; \
             create sequence px.observed; \
             create view px.entries as select id, basket_id, \
             case when id = 30 then 'seen ' || nextval('px.observed') else label end as label \
             from px.entry_rows",
        )
        .await;
    database
}

/// Every entry in key order, with its basket's entries and stickers.
fn siblings() -> TypedQuery<Entry> {
    Entry::all()
        .order_by(|e| e.id.asc())
        .include(|e| e.basket().entries())
        .include(|e| e.basket().stickers())
}

/// [`siblings`] as a Wire query.
fn wire_siblings() -> WireQuery {
    serde_json::from_value(json!({
        "target": "Entry",
        "predicate": { "true": {} },
        "orderBy": [{ "attr": "Entry.id" }],
        "includes": [
            { "segments": [{ "rel": "Entry.basket" }, { "rel": "Basket.entries" }] },
            { "segments": [{ "rel": "Entry.basket" }, { "rel": "Basket.stickers" }] },
        ],
    }))
    .unwrap()
}

fn entry_id(entry: &Node<Entry>) -> i64 {
    entry.id
}

/// The kind and code of a stream's terminal error.
fn ending(ended: Option<Error>) -> Option<(ErrorKind, &'static str)> {
    ended.map(|error| (error.kind(), error.code()))
}

const CONFLICT: (ErrorKind, &str) = (ErrorKind::InvalidData, "snapshot-fetched-row-conflict");

/// What a checked stream of [`siblings`] delivers in each representation
/// and at each page size, each the same.
async fn checked_siblings(
    db: &ScopedDatabase,
) -> (Vec<Result<i64, Issues>>, Option<(ErrorKind, &'static str)>) {
    let mut delivered = Vec::new();
    for size in [2, 9] {
        let typed = db.stream(siblings()).page_size(size).checked();
        let (roots, ended) = drained_checked(&mut { typed }).await;
        delivered.push((outcomes(roots, entry_id), ending(ended)));
        let wire = db.stream(wire_siblings()).page_size(size).checked();
        let (roots, ended) = drained_checked(&mut { wire }).await;
        delivered.push((outcomes(roots, wire_id), ending(ended)));
    }
    let first = delivered[0].clone();
    assert!(delivered.iter().all(|each| *each == first), "{delivered:?}");
    first
}

/// What a default stream of [`siblings`] delivers in each representation
/// and at each page size, each the same.
async fn default_siblings(db: &ScopedDatabase) -> (Vec<i64>, Option<(ErrorKind, &'static str)>) {
    let mut delivered = Vec::new();
    for size in [2, 9] {
        let (roots, ended) = drained(&mut db.stream(siblings()).page_size(size)).await;
        delivered.push((roots.iter().map(entry_id).collect(), ending(ended)));
        let (roots, ended) = drained(&mut db.stream(wire_siblings()).page_size(size)).await;
        delivered.push((roots.iter().map(wire_id).collect(), ending(ended)));
    }
    let first = delivered[0].clone();
    assert!(delivered.iter().all(|each| *each == first), "{delivered:?}");
    first
}

/// How each eager read and counted page of [`siblings`] refuses, default
/// then checked, each representation alike.
async fn refusals(db: &ScopedDatabase) -> [(ErrorKind, &'static str); 2] {
    let default = [
        failure(db.find(siblings()).await),
        failure(db.find(wire_siblings()).await),
        failure(db.page(siblings(), 9).await),
        failure(db.page(wire_siblings(), 9).await),
    ];
    let checked = [
        failure(db.find(siblings()).checked().await),
        failure(db.find(wire_siblings()).checked().await),
        failure(db.page(siblings(), 9).checked().await),
        failure(db.page(wire_siblings(), 9).checked().await),
    ];
    for refused in [default, checked] {
        assert!(
            refused.iter().all(|each| *each == refused[0]),
            "{refused:?}"
        );
    }
    [default[0], checked[0]]
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stream_delivers_the_roots_before_a_fetched_row_conflict_then_the_conflict() {
    let database = basket_database().await;
    let db = scope_of(&database, basket_model()).await;
    assert_eq!(
        default_siblings(&db).await,
        (vec![10, 11, 20], Some(CONFLICT))
    );
    assert_eq!(
        checked_siblings(&db).await,
        (vec![Ok(10), Ok(11), Ok(20)], Some(CONFLICT))
    );
    assert_eq!(refusals(&db).await, [CONFLICT, CONFLICT]);
    for size in [2, 9] {
        let (roots, _) = drained(&mut db.stream(siblings()).page_size(size)).await;
        let held: Vec<(i64, Vec<i64>)> = roots
            .iter()
            .map(|entry| {
                let basket = entry.basket().unwrap().unwrap();
                let entries = basket.entries().unwrap();
                (entry.id, entries.iter().map(|each| each.id).collect())
            })
            .collect();
        assert_eq!(
            held,
            [(10, vec![10, 11]), (11, vec![10, 11]), (20, vec![20])],
            "pages of {size}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_classified_root_before_a_conflict_is_delivered_in_band_and_the_conflict_ends_the_stream()
{
    let database = basket_database().await;
    store_null(&database, "entry_rows", "label", 20).await;
    let db = scope_of(&database, basket_model()).await;
    let null = issue("stored-data-attribute-null", "Entry", "label", Some(20));
    let refused = (ErrorKind::InvalidData, "stored-data-attribute-null");
    assert_eq!(
        checked_siblings(&db).await,
        (vec![Ok(10), Ok(11), Err(null)], Some(CONFLICT))
    );
    assert_eq!(default_siblings(&db).await, (vec![10, 11], Some(refused)));
    assert_eq!(refusals(&db).await, [refused, CONFLICT]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_root_reaching_a_conflict_and_a_stored_data_issue_fails_with_the_conflict() {
    let database = basket_database().await;
    store_null(&database, "baskets", "name", 3).await;
    let db = scope_of(&database, basket_model()).await;
    assert_eq!(
        checked_siblings(&db).await,
        (vec![Ok(10), Ok(11), Ok(20)], Some(CONFLICT))
    );
    assert_eq!(refusals(&db).await, [CONFLICT, CONFLICT]);

    database
        .query(
            "create or replace view px.entries as \
             select id, basket_id, label from px.entry_rows",
        )
        .await;
    let null = issue("stored-data-attribute-null", "Basket", "name", Some(3));
    assert_eq!(
        checked_siblings(&db).await,
        (vec![Ok(10), Ok(11), Ok(20), Err(null), Ok(50)], None),
        "without the conflict, basket 3's issue classifies entry 30"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_root_reaching_a_conflict_and_an_unknown_tag_fails_with_the_conflict() {
    let database = basket_database().await;
    database
        .query("insert into px.stickers (id, basket_id, kind) values (7, 3, 'moon')")
        .await;
    let db = scope_of(&database, basket_model()).await;
    assert_eq!(
        checked_siblings(&db).await,
        (vec![Ok(10), Ok(11), Ok(20)], Some(CONFLICT))
    );
    assert_eq!(refusals(&db).await, [CONFLICT, CONFLICT]);

    database
        .query(
            "create or replace view px.entries as \
             select id, basket_id, label from px.entry_rows",
        )
        .await;
    let unknown = vec![(
        "stored-data-family-tag-unknown",
        "Sticker".to_owned(),
        None,
        None,
    )];
    assert_eq!(
        checked_siblings(&db).await,
        (vec![Ok(10), Ok(11), Ok(20), Err(unknown), Ok(50)], None),
        "without the conflict, sticker 7's tag classifies entry 30"
    );
}
