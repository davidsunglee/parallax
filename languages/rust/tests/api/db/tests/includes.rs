//! A read that includes relationships: the nodes its accessors answer at
//! each path, the Wire graph the same positions render, and writes through
//! the nodes it reached.

mod common;

use common::{AppError, failure};
use parallax::prelude::*;
use parallax::{
    Database, ErrorKind, Node, NodeList, ScopedDatabase, Snapshot, Value, Wire, WireMember,
    WireObject, WireQuery,
};
use parallax_fixture_db::{PINNED_POSTGRES, TestDatabase, provisioner};
use parallax_postgres::PostgresBinding;
use serde_json::json;

#[derive(Entity, Debug)]
#[parallax(table = "inc_customer")]
#[parallax(one_to_many(orders: Order, join(id = customer_id)))]
pub struct Customer {
    #[parallax(primary_key)]
    pub id: i64,
    pub name: String,
}

#[derive(Entity, Debug)]
#[parallax(table = "inc_order")]
#[parallax(reverse_of(customer: Customer.orders))]
#[parallax(one_to_many(items: Item, join(id = order_id), order_by(sku.desc(), id)))]
pub struct Order {
    #[parallax(primary_key)]
    pub id: i64,
    pub customer_id: Option<i64>,
    pub status: String,
}

#[derive(Entity, Debug)]
#[parallax(table = "inc_item")]
#[parallax(reverse_of(order: Order.items))]
pub struct Item {
    #[parallax(primary_key)]
    pub id: i64,
    pub order_id: i64,
    pub sku: String,
}

fn model() -> TypedModel {
    TypedModel::builder()
        .entity::<Customer>()
        .entity::<Order>()
        .entity::<Item>()
        .build()
        .unwrap()
}

/// Ada has orders 10 and 11, and order 12 has no customer. Order 10 holds
/// items a, c and b, order 11 holds item a, and order 12 holds none.
async fn orders() -> (TestDatabase, ScopedDatabase) {
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    let binding = PostgresBinding::default().default_schema("px");
    database
        .create_tables(model().domain_model(), binding.clone())
        .await;
    database
        .query(
            "insert into px.inc_customer (id, name) values (1, 'Ada'); \
             insert into px.inc_order (id, customer_id, status) values \
             (10, 1, 'open'), (11, 1, 'shipped'), (12, null, 'open'); \
             insert into px.inc_item (id, order_id, sku) values \
             (100, 10, 'a'), (101, 10, 'c'), (102, 10, 'b'), (103, 11, 'a')",
        )
        .await;
    let db = Database::connect(common::adapter(&database), model(), binding)
        .await
        .unwrap()
        .using_database_login();
    (database, db)
}

/// The snapshot's orders, by key.
fn by_key(snapshot: &Snapshot<Order>) -> Vec<Node<Order>> {
    let mut orders: Vec<_> = snapshot.iter().collect();
    orders.sort_by_key(|order| order.id);
    orders
}

fn skus(items: &NodeList<Item>) -> Vec<String> {
    items.iter().map(|item| item.sku.clone()).collect()
}

fn wire_key(object: &WireObject) -> i64 {
    match object.get("id") {
        Some(Value::Int64(id)) => *id,
        other => panic!("a key is an int64, not {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_to_many_include_answers_each_parent_s_targets_in_declared_order() {
    let (_database, db) = orders().await;
    let snapshot = db
        .find(Order::all().include(OrderFields::items))
        .await
        .unwrap();
    let items: Vec<Vec<String>> = by_key(&snapshot)
        .iter()
        .map(|order| skus(&order.items().unwrap()))
        .collect();
    assert_eq!(items, [vec!["c", "b", "a"], vec!["a"], vec![]]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_to_one_include_answers_none_for_a_parent_without_a_target() {
    let (_database, db) = orders().await;
    let snapshot = db
        .find(Order::all().include(OrderFields::customer))
        .await
        .unwrap();
    let customers: Vec<Option<String>> = by_key(&snapshot)
        .iter()
        .map(|order| {
            order
                .customer()
                .unwrap()
                .map(|customer| customer.name.clone())
        })
        .collect();
    assert_eq!(
        customers,
        [Some("Ada".to_owned()), Some("Ada".to_owned()), None]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_relationship_the_read_did_not_include_at_the_node_s_path_is_unloaded() {
    let (_database, db) = orders().await;
    let order = db
        .find(Order::filter(|o| o.id.eq(10)).include(OrderFields::items))
        .one()
        .await
        .unwrap();
    let unloaded = order.customer().unwrap_err();
    let item = order.items().unwrap().first().unwrap();
    assert!(item.order().is_err(), "the include path ends at the items");
    let error = parallax::Error::from(unloaded);
    assert_eq!(
        (error.kind(), error.code()),
        (ErrorKind::Usage, "relationship-unloaded")
    );
    assert!(error.to_string().contains("customer"));

    let flat = db.find(Order::all()).await.unwrap();
    assert!(flat.iter().all(|order| order.items().is_err()));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_typed_node_renders_the_wire_graph_a_document_read_publishes() {
    let (_database, db) = orders().await;
    let typed = db
        .find(
            Order::all()
                .include(OrderFields::items)
                .include(OrderFields::customer),
        )
        .await
        .unwrap();
    let query: WireQuery = serde_json::from_value(json!({
        "target": "Order",
        "predicate": { "true": {} },
        "includes": [
            { "segments": [{ "rel": "Order.customer" }] },
            { "segments": [{ "rel": "Order.items" }] },
            { "segments": [{ "rel": "Order.items" }] },
        ],
    }))
    .unwrap();
    let wire = db.find(query).await.unwrap();
    let mut from_typed: Vec<WireObject> = typed.iter().map(|order| order.to_wire()).collect();
    let mut from_wire: Vec<WireObject> = wire.iter().map(|order| order.to_wire()).collect();
    from_typed.sort_by_key(wire_key);
    from_wire.sort_by_key(wire_key);
    assert_eq!(from_typed, from_wire);

    let first = &from_wire[0];
    let Some(WireMember::List(items)) = first.member("items") else {
        panic!("an included to-many renders as a list");
    };
    assert_eq!(
        items.iter().map(wire_key).collect::<Vec<_>>(),
        [101, 102, 100]
    );
    assert!(matches!(
        from_wire[2].member("customer"),
        Some(WireMember::Object(None))
    ));
    assert_eq!(
        serde_json::to_value(&from_wire[1]).unwrap(),
        json!({
            "id": 11,
            "customerId": 1,
            "status": "shipped",
            "customer": { "id": 1, "name": "Ada" },
            "items": [{ "id": 103, "orderId": 11, "sku": "a" }],
        })
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_node_and_a_list_outlive_the_snapshot_that_published_them() {
    let (_database, db) = orders().await;
    let (order, items) = {
        let snapshot = db
            .find(Order::filter(|o| o.id.eq(10)).include(OrderFields::items))
            .await
            .unwrap();
        let order = snapshot.first().unwrap();
        let items = order.items().unwrap();
        (order, items)
    };
    assert_eq!(order.status, "open");
    assert_eq!(skus(&items), ["c", "b", "a"]);
    let last = items.into_iter().next_back().unwrap();
    assert_eq!((last.id, format!("{last:?}").contains("sku")), (100, true));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_snapshot_a_list_and_their_iterators_index_print_and_clone() {
    let (_database, db) = orders().await;
    let snapshot = db
        .find(
            Order::filter(|o| o.id.eq(10))
                .include(OrderFields::items)
                .include(OrderFields::customer),
        )
        .await
        .unwrap();
    assert!(snapshot.get(1).is_none());
    let order = snapshot.get(0).unwrap();
    let items = order.items().unwrap();
    let mut ids = Vec::new();
    for item in &items {
        ids.push(item.id);
    }
    assert_eq!(ids, [101, 102, 100]);
    assert_eq!(items.get(1).map(|item| item.id), Some(102));
    assert!(items.get(3).is_none());
    let printed = format!("{items:?}");
    assert!(
        printed.contains("Item") && printed.contains("len: 3"),
        "{printed}"
    );

    let mut iter = items.iter();
    iter.next();
    let rest = iter.clone();
    assert_eq!(rest.len(), 2);
    assert!(format!("{rest:?}").contains("remaining: 2"));
    assert_eq!(
        iter.rev().map(|item| item.id).collect::<Vec<_>>(),
        [100, 102]
    );

    let wire = order.to_wire();
    let printed = format!("{wire:?}");
    assert!(
        printed.contains("\"status\": Value(String(\"open\"))"),
        "{printed}"
    );
    assert!(printed.contains("\"customer\": Object(Some("), "{printed}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_of_one_root_refuses_several_before_fetching_what_they_include() {
    let (database, db) = orders().await;
    database.query("drop table px.inc_item").await;
    let several = || db.find(Order::all().include(OrderFields::items));
    assert_eq!(
        failure(several().one().await),
        (ErrorKind::TooManyResults, "too-many-results-found")
    );
    assert_eq!(
        failure(several().optional().await),
        (ErrorKind::TooManyResults, "too-many-results-found")
    );
    let one = db
        .find(Order::filter(|o| o.id.eq(10)).include(OrderFields::items))
        .one()
        .await;
    assert_ne!(
        failure(one).0,
        ErrorKind::TooManyResults,
        "one root fetches what it includes"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_node_an_include_reached_amends_and_deletes_its_row() {
    let (database, db) = orders().await;
    db.transact(async |tx| {
        let order = tx
            .find(Order::filter(|o| o.id.eq(10)).include(OrderFields::items))
            .one()
            .await?;
        let items = order.items().map_err(parallax::Error::from)?;
        let first = items.first().unwrap();
        tx.amend(first.edit(|item| item.sku.set("z"))).await?;
        tx.delete(&items.get(1).unwrap()).await?;
        tx.amend(order.edit(|o| o.status.set("packed"))).await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    let rows = database
        .query("select id, sku from px.inc_item where order_id = 10 order by id")
        .await;
    assert_eq!(
        rows,
        [
            vec![Some("100".to_owned()), Some("a".to_owned())],
            vec![Some("101".to_owned()), Some("z".to_owned())],
        ]
    );
    let status = database
        .query("select status from px.inc_order where id = 10")
        .await;
    assert_eq!(status, [vec![Some("packed".to_owned())]]);
}

/// The orders in `orders`, by key.
fn sorted(orders: &NodeList<Order>) -> Vec<Node<Order>> {
    let mut orders: Vec<_> = orders.iter().collect();
    orders.sort_by_key(|order| order.id);
    orders
}

#[tokio::test(flavor = "multi_thread")]
async fn a_nested_include_answers_each_level_and_a_back_reference_the_row_it_arrived_from() {
    let (_database, db) = orders().await;
    let customer = db
        .find(
            Customer::all()
                .include(|c| c.orders().items())
                .include(|c| c.orders().customer()),
        )
        .one()
        .await
        .unwrap();
    let orders = sorted(&customer.orders().unwrap());
    let items: Vec<(i64, Vec<String>)> = orders
        .iter()
        .map(|order| (order.id, skus(&order.items().unwrap())))
        .collect();
    assert_eq!(
        items,
        [
            (10, vec!["c".to_owned(), "b".to_owned(), "a".to_owned()]),
            (11, vec!["a".to_owned()])
        ]
    );
    for order in &orders {
        let back = order.customer().unwrap().unwrap();
        assert_eq!((back.id, back.orders().is_ok()), (1, false));
        let item = order.items().unwrap().first().unwrap();
        assert!(item.order().is_err(), "the path ends at the items");
    }
}

/// Wire navigation from a module that imports no generated trait and no
/// prelude.
mod by_name {
    use parallax::{Node, NodeList, Unloaded, Value, Wire};

    pub fn orders(customer: &Node<Wire>) -> Result<NodeList<Wire>, Unloaded> {
        customer.many("orders")
    }

    pub fn customer(order: &Node<Wire>) -> Result<Option<Node<Wire>>, Unloaded> {
        order.one("customer")
    }

    pub fn key(node: &Node<Wire>) -> i64 {
        match node.to_wire().get("id") {
            Some(Value::Int64(id)) => *id,
            other => panic!("a key is an int64, not {other:?}"),
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wire_node_reaches_an_included_relationship_by_name_as_a_typed_accessor_does() {
    let (_database, db) = orders().await;
    let query: WireQuery = serde_json::from_value(json!({
        "target": "Customer",
        "predicate": { "true": {} },
        "includes": [
            { "segments": [{ "rel": "Customer.orders" }, { "rel": "Order.items" }] },
            { "segments": [{ "rel": "Customer.orders" }, { "rel": "Order.customer" }] },
        ],
    }))
    .unwrap();
    let customer = db.find(query).one().await.unwrap();
    let typed = db
        .find(
            Customer::all()
                .include(|c| c.orders().items())
                .include(|c| c.orders().customer()),
        )
        .one()
        .await
        .unwrap();

    let orders = by_name::orders(&customer).unwrap();
    let typed_orders = typed.orders().unwrap();
    assert_eq!(
        orders
            .iter()
            .map(|order| order.to_wire())
            .collect::<Vec<_>>(),
        typed_orders
            .iter()
            .map(|order| order.to_wire())
            .collect::<Vec<_>>()
    );
    let mut orders: Vec<Node<Wire>> = orders.iter().collect();
    orders.sort_by_key(by_name::key);
    let items = orders[0].many("items").unwrap();
    assert_eq!(
        items
            .iter()
            .map(|item| by_name::key(&item))
            .collect::<Vec<_>>(),
        [101, 102, 100]
    );
    let back = by_name::customer(&orders[0]).unwrap().unwrap();
    assert_eq!(by_name::key(&back), 1);
    assert!(
        back.many("orders").is_err(),
        "the path ends at the customer"
    );
    assert!(items.first().unwrap().one("order").is_err());

    for (unloaded, name) in [
        (customer.one("orders").map(drop).unwrap_err(), "orders"),
        (
            orders[0].many("customer").map(drop).unwrap_err(),
            "customer",
        ),
        (customer.many("invoices").map(drop).unwrap_err(), "invoices"),
    ] {
        let error = parallax::Error::from(unloaded);
        assert_eq!(
            (error.kind(), error.code()),
            (ErrorKind::Usage, "relationship-unloaded")
        );
        assert!(error.to_string().contains(name), "{error}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wire_node_answers_none_for_a_loaded_to_one_without_a_target() {
    let (_database, db) = orders().await;
    let query: WireQuery = serde_json::from_value(json!({
        "target": "Order",
        "predicate": { "eq": { "path": "Order.id", "value": 12 } },
        "includes": [{ "segments": [{ "rel": "Order.customer" }] }],
    }))
    .unwrap();
    let order = db.find(query).one().await.unwrap();
    assert!(by_name::customer(&order).unwrap().is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_row_two_paths_reach_is_loaded_as_each_path_includes() {
    let (_database, db) = orders().await;
    let order = db
        .find(
            Order::filter(|o| o.id.eq(10))
                .include(OrderFields::items)
                .include(|o| o.customer().orders()),
        )
        .one()
        .await
        .unwrap();
    assert_eq!(skus(&order.items().unwrap()), ["c", "b", "a"]);
    let customer = order.customer().unwrap().unwrap();
    let reached = sorted(&customer.orders().unwrap());
    assert_eq!(
        reached.iter().map(|order| order.id).collect::<Vec<_>>(),
        [10, 11]
    );
    assert!(reached[0].items().is_err() && reached[0].customer().is_err());
    let wire = serde_json::to_value(order.to_wire()).unwrap();
    let mut orders = wire["customer"]["orders"].as_array().unwrap().clone();
    orders.sort_by_key(|order| order["id"].as_i64());
    assert_eq!(
        orders[0],
        json!({ "id": 10, "customerId": 1, "status": "open" })
    );
    assert_eq!(wire["items"].as_array().map(Vec::len), Some(3));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_retained_graph_reads_what_it_fetched_while_a_later_read_sees_the_attempt_s_writes() {
    let (database, db) = orders().await;
    db.transact(async |tx| {
        let order = tx
            .find(
                Order::filter(|o| o.id.eq(10))
                    .include(OrderFields::items)
                    .include(OrderFields::customer),
            )
            .one()
            .await?;
        let items = order.items().map_err(parallax::Error::from)?;
        tx.amend(items.first().unwrap().edit(|item| item.sku.set("z")))
            .await?;
        tx.delete(&items.get(1).unwrap()).await?;
        tx.insert(Item {
            id: 104,
            order_id: 10,
            sku: "d".to_owned(),
        })
        .await?;
        let reread = tx
            .find(Order::filter(|o| o.id.eq(10)).include(OrderFields::items))
            .one()
            .await?;
        assert_eq!(
            skus(&reread.items().map_err(parallax::Error::from)?),
            ["z", "d", "a"]
        );
        assert_eq!(skus(&items), ["c", "b", "a"]);
        let customer = order.customer().map_err(parallax::Error::from)?;
        assert_eq!(customer.map(|c| c.name.clone()).as_deref(), Some("Ada"));
        tx.amend(items.get(2).unwrap().edit(|item| item.sku.set("y")))
            .await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    let rows = database
        .query("select id, sku from px.inc_item where order_id = 10 order by id")
        .await;
    assert_eq!(
        rows,
        [
            vec![Some("100".to_owned()), Some("y".to_owned())],
            vec![Some("101".to_owned()), Some("z".to_owned())],
            vec![Some("104".to_owned()), Some("d".to_owned())],
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_path_past_a_back_reference_or_an_unbuilt_clause_is_refused_before_any_statement() {
    let (database, db) = orders().await;
    database
        .query("drop table px.inc_item, px.inc_order, px.inc_customer cascade")
        .await;
    assert_eq!(
        failure(
            db.find(Order::all().include(|o| o.items().order().items()))
                .await
        ),
        (ErrorKind::Usage, "deep-fetch-past-back-reference")
    );
    for clause in [
        json!({ "temporal": { "valid-time": { "asOf": "latest" } } }),
        json!({ "narrowTo": ["Order"] }),
        json!({ "includes": [{ "appliesTo": ["Order"], "segments": [{ "rel": "Order.items" }] }] }),
    ] {
        let mut document = json!({ "target": "Order", "predicate": { "true": {} } });
        document
            .as_object_mut()
            .unwrap()
            .extend(clause.as_object().unwrap().clone());
        let query: WireQuery = serde_json::from_value(document).unwrap();
        assert_eq!(
            failure(db.find(query).await),
            (ErrorKind::Usage, "query-feature-unsupported"),
            "{clause}"
        );
    }
}
