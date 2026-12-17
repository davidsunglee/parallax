//! A read filtered through relationships: dotted to-one paths, presence and
//! quantifiers, in their Typed and document spellings.

mod common;

use common::{binding, failure};
use parallax::prelude::*;
use parallax::{Database, ErrorKind, Predicate, ScopedDatabase, Snapshot, Value, Wire, WireQuery};
use parallax_fixture_db::{PINNED_POSTGRES, TestDatabase, provisioner};
use parallax_postgres::PostgresBinding;
use serde_json::{Value as Json, json};

#[derive(Entity, Debug)]
#[parallax(table = "nav_customer")]
#[parallax(one_to_many(orders: Order, join(id = customer_id)))]
pub struct Customer {
    #[parallax(primary_key)]
    pub id: i64,
    pub name: String,
    pub tier: Option<String>,
}

#[derive(Entity, Debug)]
#[parallax(table = "nav_order")]
#[parallax(reverse_of(customer: Customer.orders))]
#[parallax(one_to_many(items: Item, join(id = order_id)))]
pub struct Order {
    #[parallax(primary_key)]
    pub id: i64,
    pub customer_id: Option<i64>,
    pub status: String,
}

#[derive(Entity, Debug)]
#[parallax(table = "nav_item")]
#[parallax(reverse_of(order: Order.items))]
pub struct Item {
    #[parallax(primary_key)]
    pub id: i64,
    pub order_id: i64,
    pub sku: String,
    pub quantity: Option<i32>,
}

#[derive(ValueObject, Debug)]
pub struct Address {
    pub city: String,
}

#[derive(Entity, Debug)]
#[parallax(table = "nav_patron", temporality = transaction_time)]
#[parallax(one_to_many(purchases: Purchase, join(id = patron_id)))]
pub struct Patron {
    #[parallax(primary_key)]
    pub id: i64,
    pub name: String,
    pub tags: Vec<String>,
    pub address: Option<Address>,
}

#[derive(Entity, Debug)]
#[parallax(table = "nav_purchase")]
#[parallax(reverse_of(patron: Patron.purchases))]
pub struct Purchase {
    #[parallax(primary_key)]
    pub id: i64,
    pub patron_id: Option<i64>,
    pub note: Option<String>,
}

fn model() -> TypedModel {
    TypedModel::builder()
        .entity::<Customer>()
        .entity::<Order>()
        .entity::<Item>()
        .build()
        .unwrap()
}

/// Ada, a gold customer, has orders 10 and 11; Grace, of no tier, has order
/// 12; Lin has none; and order 13 has no customer. Order 10 holds an item
/// of unknown quantity, and order 13 holds none.
async fn orders() -> (TestDatabase, ScopedDatabase) {
    orders_in("px").await
}

/// The orders of [`orders`], with every table in `schema`.
async fn orders_in(schema: &str) -> (TestDatabase, ScopedDatabase) {
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    let binding = PostgresBinding::default().default_schema(schema);
    database
        .create_tables(model().domain_model(), binding.clone())
        .await;
    database
        .query(&format!(
            "insert into \"{schema}\".nav_customer (id, name, tier) values \
             (1, 'Ada', 'gold'), (2, 'Grace', null), (3, 'Lin', 'silver'); \
             insert into \"{schema}\".nav_order (id, customer_id, status) values \
             (10, 1, 'open'), (11, 1, 'shipped'), (12, 2, 'open'), (13, null, 'open'); \
             insert into \"{schema}\".nav_item (id, order_id, sku, quantity) values \
             (100, 10, 'a', 2), (101, 10, 'b', null), (102, 11, 'a', 5), (103, 12, 'c', 1)",
        ))
        .await;
    let db = Database::connect(common::adapter(&database), model(), binding)
        .await
        .unwrap()
        .using_database_login();
    (database, db)
}

fn document(target: &str, predicate: &Json) -> WireQuery {
    serde_json::from_value(json!({ "target": target, "predicate": predicate })).unwrap()
}

fn sorted(mut ids: Vec<i64>) -> Vec<i64> {
    ids.sort_unstable();
    ids
}

fn wire_ids(snapshot: &Snapshot<Wire>) -> Vec<i64> {
    sorted(
        snapshot
            .iter()
            .map(|node| match node.to_wire().get("id") {
                Some(Value::Int64(id)) => *id,
                other => panic!("a key is an int64, not {other:?}"),
            })
            .collect(),
    )
}

/// Each predicate over orders, its document spelling, and the orders both
/// select.
fn order_predicates() -> Vec<(Predicate<Order>, Json, Vec<i64>)> {
    let o = &Order::FIELDS;
    vec![
        (
            o.customer().name.eq("Ada"),
            json!({ "eq": { "path": "Order.customer.name", "value": "Ada" } }),
            vec![10, 11],
        ),
        (
            o.customer().tier.is_null(),
            json!({ "isNull": { "path": "Order.customer.tier" } }),
            vec![12, 13],
        ),
        (
            o.customer().name.ne("Ada"),
            json!({ "notEq": { "path": "Order.customer.name", "value": "Ada" } }),
            vec![12],
        ),
        (
            o.customer().exists(),
            json!({ "exists": { "path": "Order.customer" } }),
            vec![10, 11, 12],
        ),
        (
            o.customer().not_exists(),
            json!({ "notExists": { "path": "Order.customer" } }),
            vec![13],
        ),
        (
            o.customer().exists_where(|c| c.tier.eq("gold")),
            json!({ "exists": { "path": "Order.customer",
                "where": { "eq": { "path": "tier", "value": "gold" } } } }),
            vec![10, 11],
        ),
        (
            o.customer().not_exists_where(|c| c.tier.eq("gold")),
            json!({ "notExists": { "path": "Order.customer",
                "where": { "eq": { "path": "tier", "value": "gold" } } } }),
            vec![12, 13],
        ),
        (
            o.items().any(|i| i.sku.eq("a")),
            json!({ "any": { "path": "Order.items",
                "where": { "eq": { "path": "sku", "value": "a" } } } }),
            vec![10, 11],
        ),
        (
            o.items().all(|i| i.quantity.gt(1)),
            json!({ "all": { "path": "Order.items",
                "where": { "greaterThan": { "path": "quantity", "value": 1 } } } }),
            vec![11, 13],
        ),
        (
            o.items().none(|i| i.sku.eq("a")),
            json!({ "none": { "path": "Order.items",
                "where": { "eq": { "path": "sku", "value": "a" } } } }),
            vec![12, 13],
        ),
        (
            o.items().is_empty(),
            json!({ "none": { "path": "Order.items" } }),
            vec![13],
        ),
        (
            o.items().not_empty().and(o.customer().name.eq("Grace")),
            json!({ "and": { "operands": [
                { "any": { "path": "Order.items" } },
                { "eq": { "path": "Order.customer.name", "value": "Grace" } },
            ] } }),
            vec![12],
        ),
    ]
}

#[tokio::test(flavor = "multi_thread")]
async fn a_predicate_through_relationships_selects_alike_in_both_spellings() {
    let (_database, db) = orders().await;
    for (typed, documented, expected) in order_predicates() {
        let found = db.find(Order::filter(|_| typed)).await.unwrap();
        assert_eq!(
            sorted(found.iter().map(|order| order.id).collect()),
            expected,
            "{documented}"
        );
        let read = db.find(document("Order", &documented)).await.unwrap();
        assert_eq!(wire_ids(&read), expected, "{documented}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_quantifier_nests_and_a_path_continues_past_a_to_one_relationship() {
    let (_database, db) = orders().await;
    let customers = db
        .find(Customer::filter(|c| {
            c.orders().any(|o| o.items().any(|i| i.sku.eq("c")))
        }))
        .await
        .unwrap();
    assert_eq!(
        customers
            .iter()
            .map(|customer| customer.id)
            .collect::<Vec<_>>(),
        [2]
    );
    let items = db
        .find(Item::filter(|i| i.order().customer().name.eq("Grace")))
        .await
        .unwrap();
    assert_eq!(items.iter().map(|item| item.id).collect::<Vec<_>>(), [103]);
    let siblings = db
        .find(Item::filter(|i| i.order().items().any(|j| j.sku.eq("b"))))
        .await
        .unwrap();
    assert_eq!(
        sorted(siblings.iter().map(|item| item.id).collect()),
        [100, 101]
    );
}

/// The open orders, in whichever scope reads them.
fn is_open<S>(o: &OrderFields<S>) -> Predicate<S> {
    o.status.eq("open")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_helper_generic_over_its_scope_reads_the_queried_scope_and_each_bound_one() {
    let (_database, db) = orders().await;
    let open = db.find(Order::filter(is_open)).await.unwrap();
    assert_eq!(
        sorted(open.iter().map(|order| order.id).collect()),
        [10, 12, 13]
    );
    let customers = db
        .find(Customer::filter(|c| c.orders().any(|o| is_open(o))))
        .await
        .unwrap();
    assert_eq!(
        sorted(customers.iter().map(|customer| customer.id).collect()),
        [1, 2]
    );
    let items = db
        .find(Item::filter(|i| i.order().exists_where(|o| is_open(o))))
        .await
        .unwrap();
    assert_eq!(
        sorted(items.iter().map(|item| item.id).collect()),
        [100, 101, 103]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_raw_identifier_holds_any_character_a_navigated_read_writes() {
    let (_database, db) = orders_in("nav\u{1}0\u{3}\u{2}0\u{3}\u{4}").await;
    let customers = db
        .find(Customer::filter(|c| {
            c.orders()
                .any(|o| o.items().any(|i| i.order().customer().name.eq("Grace")))
        }))
        .await
        .unwrap();
    assert_eq!(
        customers
            .iter()
            .map(|customer| customer.id)
            .collect::<Vec<_>>(),
        [2]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_path_the_model_refuses_fails_when_the_read_is_awaited() {
    let (_database, db) = orders().await;
    assert_eq!(
        failure(
            db.find(Order::all().order_by(|o| o.customer().name.asc()))
                .await
        ),
        (ErrorKind::Usage, "query-clause-invalid")
    );
    assert_eq!(
        failure(
            db.find(Customer::filter(|c| c.orders().items().is_empty()))
                .await
        ),
        (ErrorKind::Usage, "path-crosses-many"),
        "only a quantifier crosses the to-many relationship whose relationships its token offers"
    );
    let crossing = json!({ "eq": { "path": "Customer.orders.status", "value": "open" } });
    assert_eq!(
        failure(db.find(document("Customer", &crossing)).await),
        (ErrorKind::Usage, "path-crosses-many")
    );
    let unbounded = serde_json::from_value::<WireQuery>(json!({
        "target": "Order",
        "predicate": { "all": { "path": "Order.items" } },
    }));
    assert!(
        unbounded
            .unwrap_err()
            .to_string()
            .contains("`all` over Order.items states no `where`")
    );
}

/// A purchase of a patron, a temporal entity holding a scalar collection
/// and a value object, so no read reaches a patron. Each refusal precedes
/// any statement.
async fn purchases() -> (TestDatabase, ScopedDatabase) {
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    let model = TypedModel::builder()
        .entity::<Patron>()
        .entity::<Purchase>()
        .build()
        .unwrap();
    let db = Database::connect(common::adapter(&database), model, binding())
        .await
        .unwrap()
        .using_database_login();
    (database, db)
}

async fn refusals(db: &ScopedDatabase, refused: impl IntoIterator<Item = (Json, &'static str)>) {
    for (predicate, code) in refused {
        assert_eq!(
            failure(db.find(document("Purchase", &predicate)).await),
            (ErrorKind::Usage, code),
            "{predicate}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_path_continues_only_through_to_one_relationships_and_ends_on_what_its_operation_reads() {
    let (_database, db) = purchases().await;
    let is_null = |path: &str| json!({ "isNull": { "path": path } });
    let any = |path: &str| json!({ "any": { "path": path } });
    let exists = |path: &str| json!({ "exists": { "path": path } });
    refusals(
        &db,
        [
            (
                is_null("Purchase.patron.purchases.note"),
                "path-crosses-many",
            ),
            (
                is_null("Purchase.patron.address.city"),
                "entity-shape-unsupported",
            ),
            (
                is_null("Purchase.patron.address"),
                "entity-shape-unsupported",
            ),
            (is_null("Purchase.patron"), "path-target-kind-mismatch"),
            (is_null("Purchase.missing.note"), "path-unknown-member"),
            (is_null("Purchase.note.length"), "path-unknown-member"),
            (is_null("Purchase.patron.missing"), "path-unknown-member"),
            (any("Purchase.patron"), "path-target-kind-mismatch"),
            (any("Purchase.note"), "path-target-kind-mismatch"),
            (any("Purchase.patron.tags"), "entity-shape-unsupported"),
            (any("Purchase.patron.address"), "entity-shape-unsupported"),
            (any("Purchase.patron.missing"), "path-unknown-member"),
            (
                exists("Purchase.patron.purchases"),
                "path-target-kind-mismatch",
            ),
            (exists("Purchase.patron.tags"), "path-target-kind-mismatch"),
            (
                exists("Purchase.patron.address"),
                "entity-shape-unsupported",
            ),
        ],
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bound_scope_reads_relative_paths_and_the_queried_position_qualified_ones() {
    let (_database, db) = purchases().await;
    let is_null = |path: &str| json!({ "isNull": { "path": path } });
    refusals(
        &db,
        [
            (
                json!({ "any": { "path": "Purchase.patron.purchases",
                    "where": is_null("Purchase.note") } }),
                "predicate-subject-outside-scope",
            ),
            (is_null("note"), "predicate-subject-outside-scope"),
            (is_null("Patron.name"), "attribute-outside-active-position"),
            (is_null("Missing.name"), "entity-not-in-model"),
        ],
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn every_entity_a_query_reaches_is_judged_after_the_query_is_diagnosed() {
    let (_database, db) = purchases().await;
    let name_is = |value: Json| json!({ "eq": { "path": "Purchase.patron.name", "value": value } });
    refusals(
        &db,
        [
            (name_is(json!(true)), "neutral-literal-type-mismatch"),
            (name_is(json!("Ada")), "entity-shape-unsupported"),
            (
                json!({ "exists": { "path": "Purchase.patron" } }),
                "entity-shape-unsupported",
            ),
        ],
    )
    .await;
    assert_eq!(
        failure(
            db.find(Purchase::all().order_by(|p| p.patron().name.asc()))
                .await
        ),
        (ErrorKind::Usage, "query-clause-invalid")
    );
}
