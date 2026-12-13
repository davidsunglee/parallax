//! Stored data the model does not admit, written past the framework: each
//! root that reaches it is classified, in both representations and views,
//! whichever delivery reads it.

mod common;

use common::{
    AppError, Item, ItemFields, ItemRelationships, Order, TestDatabase, app_failure, drained,
    drained_checked, failure, order_database, order_scope, retype_column, store_null,
};
use parallax::prelude::*;
use parallax::{
    Concurrency, ErrorKind, InvalidRoot, Node, TypedQuery, Value, Version, Wire, WireQuery,
};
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
    assert_eq!(invalid.issues()[0].rejected_value(), Some(&Value::Null));
    assert_eq!(
        invalid.to_string(),
        "Item [Int64(20)]: the field orderId holds a null, which it does not admit"
    );
    let wire = db.find(wire_items(&[])).checked().await.unwrap();
    assert_eq!(outcomes(&wire, wire_id), expected);
    assert_eq!(Some(failure(db.find(items()).await)), refused);
    assert_eq!(Some(failure(db.find(wire_items(&[])).await)), refused);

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
        let ended = ended.map(|error| (error.kind(), error.code()));
        let ids: Vec<i64> = roots.iter().map(typed_id).collect();
        assert_eq!((ids, ended), (vec![10, 11], refused), "pages of {size}");
        let (roots, ended) = drained(&mut db.stream(wire_items(&[])).page_size(size)).await;
        let ended = ended.map(|error| (error.kind(), error.code()));
        let ids: Vec<i64> = roots.iter().map(wire_id).collect();
        assert_eq!((ids, ended), (vec![10, 11], refused), "pages of {size}");

        let checked = db.stream(items()).page_size(size).checked();
        let (roots, ended) = drained_checked(&mut { checked }).await;
        assert_eq!(
            (outcomes(roots, typed_id), ended.is_none()),
            (expected.clone(), true)
        );
        let checked = db.stream(wire_items(&[])).page_size(size).checked();
        let (roots, ended) = drained_checked(&mut { checked }).await;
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
    let wire = db
        .find(wire_items(&["Item.order"]))
        .checked()
        .await
        .unwrap();
    assert_eq!(outcomes(&wire, wire_id), expected);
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
    assert_eq!(invalid.issues()[0].rejected_value(), Some(&Value::Null));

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
async fn an_object_no_root_reaches_is_charged_to_no_root() {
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
