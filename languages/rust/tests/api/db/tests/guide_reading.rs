//! The examples of the usage guide's chapter on reading.

mod shop;

use parallax::ErrorKind;
use parallax_lifecycle_recorder::EventField;
use serde_json::{Value as Json, json};

#[tokio::test]
async fn a_query_filters_orders_and_limits_what_a_find_returns() {
    // example: reading-find
    use parallax::prelude::*;
    use parallax::{ScopedDatabase, Snapshot};
    use rust_decimal::Decimal;

    use crate::shop::Order;

    async fn open_orders(
        db: &ScopedDatabase,
        minimum: Decimal,
    ) -> Result<Snapshot<Order>, parallax::Error> {
        let query = Order::filter(|o| o.status.eq("open").and(o.total.ge(minimum)))
            .order_by(|o| o.placed_at.desc())
            .limit(20);
        db.find(query).await
    }
    // /example

    let (database, db) = shop::open().await;
    let ids = async |minimum: i64| {
        let orders = open_orders(&db, minimum.into()).await.unwrap();
        orders.iter().map(|order| order.id).collect::<Vec<_>>()
    };
    assert_eq!(ids(30).await, [3, 1], "order 2 costs more and is shipped");
    assert_eq!(ids(80).await, [3, 1], "order 3 costs 80");
    assert_eq!(ids(81).await, [1]);
    database
        .query(
            "insert into shop.orders (id, customer_id, status, total, placed_at, version) \
             select 100 + day, 1, 'open', 30, '2026-01-01Z'::timestamptz + day * interval '1 day', 1 \
             from generate_series(1, 20) as day",
        )
        .await;
    let newest: Vec<i64> = [3, 1].into_iter().chain((103..=120).rev()).collect();
    assert_eq!(ids(30).await, newest);
}

#[tokio::test]
async fn one_and_optional_state_how_many_rows_a_find_expects() {
    // example: reading-one
    use parallax::prelude::*;
    use parallax::{Node, ScopedDatabase};

    use crate::shop::Customer;

    async fn customer(db: &ScopedDatabase, id: i64) -> Result<Node<Customer>, parallax::Error> {
        db.find(Customer::filter(|c| c.id.eq(id))).one().await
    }

    async fn customer_with_email(
        db: &ScopedDatabase,
        email: &str,
    ) -> Result<Option<Node<Customer>>, parallax::Error> {
        let query = Customer::filter(|c| c.email.eq(email));
        db.find(query).optional().await
    }
    // /example

    let (_database, db) = shop::open().await;
    assert_eq!(customer(&db, 2).await.unwrap().name, "Grace Hopper");
    let missing = customer(&db, 9).await.unwrap_err();
    assert_eq!(missing.kind(), ErrorKind::NoResult);
    let ada = customer_with_email(&db, "ada@example.com").await.unwrap();
    assert_eq!(ada.unwrap().id, 1);
    let nobody = customer_with_email(&db, "nobody@example.com").await;
    assert!(nobody.unwrap().is_none());
}

#[tokio::test]
async fn a_filter_reads_value_objects_and_related_entities() {
    // example: reading-paths
    use parallax::prelude::*;
    use parallax::{ScopedDatabase, Snapshot};

    use crate::shop::{Customer, Order};

    async fn buyers_in(
        db: &ScopedDatabase,
        city: &str,
        product: &str,
    ) -> Result<Snapshot<Customer>, parallax::Error> {
        let query = Customer::filter(|c| {
            c.address
                .city
                .eq(city)
                .and(c.orders().any(|o| o.lines().any(|l| l.product.eq(product))))
        });
        db.find(query).await
    }

    async fn orders_of(
        db: &ScopedDatabase,
        customer: &str,
    ) -> Result<Snapshot<Order>, parallax::Error> {
        db.find(Order::filter(|o| o.customer().name.eq(customer)))
            .await
    }
    // /example

    let (_database, db) = shop::open().await;
    for (city, product, expected) in [
        ("London", "pen", vec![1]),
        ("New York", "lamp", vec![2]),
        ("London", "lamp", vec![]),
    ] {
        let buyers = buyers_in(&db, city, product).await.unwrap();
        let buyers: Vec<_> = buyers.iter().map(|buyer| buyer.id).collect();
        assert_eq!(buyers, expected, "{product} in {city}");
    }
    let orders = orders_of(&db, "Ada Lovelace").await.unwrap();
    let mut orders: Vec<_> = orders.iter().map(|order| order.id).collect();
    orders.sort_unstable();
    assert_eq!(orders, [1, 2]);
}

#[tokio::test]
async fn a_condition_and_a_read_are_shared_as_functions() {
    // example: reading-shared
    use parallax::prelude::*;
    use parallax::{Predicate, Snapshot};

    use crate::shop::{Customer, Order, OrderFields};

    fn is_open<S>(o: &OrderFields<S>) -> Predicate<S> {
        o.status.eq("open")
    }

    async fn all_open_orders(db: &impl Readable) -> Result<Snapshot<Order>, parallax::Error> {
        db.find(Order::filter(is_open).order_by(|o| o.id.asc()))
            .await
    }

    async fn waiting_customers(db: &impl Readable) -> Result<Snapshot<Customer>, parallax::Error> {
        let query = Customer::filter(|c| c.orders().any(|o| is_open(o)));
        db.find(query.order_by(|c| c.id.asc())).await
    }
    // /example

    let (database, db) = shop::open().await;
    let found = async || {
        let orders = all_open_orders(&db).await.unwrap();
        let customers = db.read_only(async |tx| waiting_customers(tx).await).await;
        let customers = customers.unwrap();
        (
            orders.iter().map(|order| order.id).collect::<Vec<_>>(),
            customers.iter().map(|c| c.id).collect::<Vec<_>>(),
        )
    };
    assert_eq!(found().await, (vec![1, 3], vec![1, 2]));
    database
        .query("update shop.orders set status = 'shipped' where id = 3")
        .await;
    assert_eq!(found().await, (vec![1], vec![1]));
}

#[tokio::test]
async fn an_included_graph_is_followed_from_its_root() {
    // example: reading-graph
    use parallax::ScopedDatabase;
    use parallax::prelude::*;

    use crate::shop::{Customer, CustomerRelationships, OrderRelationships};

    async fn bought(db: &ScopedDatabase, customer: i64) -> Result<Vec<String>, parallax::Error> {
        let query = Customer::filter(|c| c.id.eq(customer)).include(|c| c.orders().lines());
        let customer = db.find(query).one().await?;
        let mut bought = Vec::new();
        for order in customer.orders()? {
            for line in order.lines()? {
                bought.push(format!("{} {}", line.quantity, line.product));
            }
        }
        Ok(bought)
    }
    // /example

    let (_database, db) = shop::open().await;
    assert_eq!(
        bought(&db, 1).await.unwrap(),
        ["8 notebook", "10 pen", "1 ink"]
    );
    assert_eq!(bought(&db, 3).await.unwrap(), [""; 0]);
    let customer = db.find(Customer::filter(|c| c.id.eq(1))).one().await;
    let unloaded = customer.unwrap().orders().unwrap_err();
    assert_eq!(parallax::Error::from(unloaded).kind(), ErrorKind::Usage);
}

#[tokio::test]
async fn a_read_of_a_family_s_root_matches_on_the_variant_of_each_node() {
    // example: reading-variants
    use parallax::ScopedDatabase;
    use parallax::prelude::*;

    use crate::shop::{Payment, PaymentVariant};

    async fn payments(db: &ScopedDatabase) -> Result<Vec<String>, parallax::Error> {
        let payments = db.find(Payment::all().order_by(|p| p.id.asc())).await?;
        let described = payments.iter().map(|payment| match payment.variant() {
            PaymentVariant::CardPayment(card) => {
                format!("{} by card {}", card.amount, card.last_four)
            }
            PaymentVariant::BankTransfer(transfer) => {
                format!("{} by transfer {}", transfer.amount, transfer.reference)
            }
        });
        Ok(described.collect())
    }
    // /example

    let (_database, db) = shop::open().await;
    assert_eq!(
        payments(&db).await.unwrap(),
        ["35.50 by card 4242", "20.00 by transfer REF-7"]
    );
}

#[tokio::test]
async fn a_page_says_whether_another_follows_it() {
    // example: reading-page
    use parallax::ScopedDatabase;
    use parallax::prelude::*;

    use crate::shop::Customer;

    async fn customer_names(
        db: &ScopedDatabase,
        page: usize,
    ) -> Result<(Vec<String>, bool), parallax::Error> {
        let size = 2;
        let query = Customer::all().order_by(|c| c.name.asc());
        let customers = db.page(query, size).offset(page * size).await?;
        let names = customers.iter().map(|c| c.name.clone()).collect();
        Ok((names, customers.has_next()))
    }
    // /example

    let (_database, db) = shop::open().await;
    let first = ["Ada Lovelace", "Alan Turing"].map(str::to_owned).to_vec();
    assert_eq!(customer_names(&db, 0).await.unwrap(), (first, true));
    let second = vec!["Grace Hopper".to_owned()];
    assert_eq!(customer_names(&db, 1).await.unwrap(), (second, false));
}

#[tokio::test]
async fn a_stream_hands_out_one_node_at_a_time() {
    // example: reading-stream
    use parallax::ScopedDatabase;
    use parallax::prelude::*;
    use rust_decimal::Decimal;

    use crate::shop::Order;

    async fn total_sold(db: &ScopedDatabase) -> Result<Decimal, parallax::Error> {
        let mut orders = db.stream(Order::all()).page_size(500);
        let mut total = Decimal::ZERO;
        while let Some(order) = orders.try_next().await? {
            total += order.total;
        }
        Ok(total)
    }
    // /example

    let (_database, db, recorder) = shop::open_recorded().await;
    assert_eq!(total_sold(&db).await.unwrap(), Decimal::new(23_550, 2));
    let events = recorder.events();
    let sizes = events.iter().filter_map(|e| e.count(EventField::BatchSize));
    assert_eq!(sizes.collect::<Vec<_>>(), [500]);
}

#[tokio::test]
async fn a_price_is_read_as_of_a_day_and_as_the_shop_knew_it() {
    // example: reading-prices
    use parallax::prelude::*;
    use parallax::{AsOf, ScopedDatabase, Timestamp};
    use rust_decimal::Decimal;

    use crate::shop::Price;

    async fn price_on(
        db: &ScopedDatabase,
        sku: &str,
        day: Timestamp,
    ) -> Result<Decimal, parallax::Error> {
        let query = Price::filter(|p| p.sku.eq(sku)).valid_time(AsOf(day));
        Ok(db.find(query).one().await?.amount)
    }

    async fn price_as_known(
        db: &ScopedDatabase,
        sku: &str,
        day: Timestamp,
        known: Timestamp,
    ) -> Result<Decimal, parallax::Error> {
        let query = Price::filter(|p| p.sku.eq(sku))
            .valid_time(AsOf(day))
            .tx_time(AsOf(known));
        Ok(db.find(query).one().await?.amount)
    }
    // /example

    let (database, db) = shop::open().await;
    database
        .query(
            "insert into shop.price (sku, amount, from_z, thru_z, in_z, out_z) values \
             ('ink', 3.00, '2026-01-01Z', 'infinity', '2025-12-01Z', 'infinity')",
        )
        .await;
    let day = |day: &str| format!("{day}T00:00:00Z").parse::<Timestamp>().unwrap();
    let [march, may, january] = ["2026-03-01", "2026-05-01", "2026-01-10"].map(day);
    let [low, high] = [10_00, 12_50].map(|cents| Decimal::new(cents, 2));
    assert_eq!(price_on(&db, "notebook", march).await.unwrap(), low);
    assert_eq!(price_on(&db, "notebook", may).await.unwrap(), high);
    let known = price_as_known(&db, "notebook", may, january).await;
    assert_eq!(known.unwrap(), low);
}

#[tokio::test]
async fn a_wire_read_names_its_entity_and_reads_fields_by_name() {
    // example: reading-wire
    use parallax::prelude::*;
    use parallax::{ScopedDatabase, Value, Wire};

    async fn field_of(
        db: &ScopedDatabase,
        entity: &str,
        id: i64,
        field: &str,
    ) -> Result<Option<Value>, parallax::Error> {
        let object = db.find(Wire::query(entity).eq("id", id)).one().await?;
        Ok(object.to_wire().get(field).cloned())
    }
    // /example

    let (_database, db) = shop::open().await;
    for (entity, id, field, expected) in [
        ("Order", 3, "note", Some(Value::from("gift"))),
        ("Order", 1, "note", Some(Value::Null)),
        ("Customer", 2, "name", Some(Value::from("Grace Hopper"))),
        ("Customer", 2, "note", None),
        ("Customer", 2, "address", None),
    ] {
        let found = field_of(&db, entity, id, field).await.unwrap();
        assert_eq!(found, expected, "{entity}.{field}");
    }
    let unknown = field_of(&db, "Ordr", 3, "note").await.unwrap_err();
    assert_eq!(unknown.kind(), ErrorKind::Usage, "{unknown:?}");
}

#[tokio::test]
async fn a_typed_node_is_projected_to_its_wire_value() {
    // example: reading-json
    use std::error::Error;

    use parallax::ScopedDatabase;
    use parallax::prelude::*;

    use crate::shop::{Order, OrderFields};

    async fn order_json(db: &ScopedDatabase, id: i64) -> Result<String, Box<dyn Error>> {
        let query = Order::filter(|o| o.id.eq(id)).include(OrderFields::lines);
        let order = db.find(query).one().await?;
        Ok(serde_json::to_string_pretty(&order.to_wire())?)
    }
    // /example

    let (_database, db) = shop::open().await;
    let order = order_json(&db, 3).await.unwrap();
    assert_eq!(
        serde_json::from_str::<Json>(&order).unwrap(),
        json!({
            "id": 3,
            "customerId": 2,
            "status": "open",
            "total": "80.00",
            "placedAt": "2026-03-05T11:15:00.000000Z",
            "note": "gift",
            "version": 1,
            "lines": [
                {"id": 30, "orderId": 3, "lineNo": 1, "product": "lamp", "quantity": 1},
            ],
        })
    );
}

#[tokio::test]
async fn a_query_document_is_read_run_and_written() {
    // example: reading-documents
    use std::error::Error;

    use parallax::prelude::*;
    use parallax::{ScopedDatabase, WireObject, WireQuery, prepare_model};
    use parallax_postgres::PostgresBinding;

    use crate::shop::Order;

    async fn search(db: &ScopedDatabase, document: &str) -> Result<String, Box<dyn Error>> {
        let query: WireQuery = serde_json::from_str(document)?;
        let found = db.find(query).await?;
        let found: Vec<WireObject> = found.iter().map(|node| node.to_wire()).collect();
        Ok(serde_json::to_string(&found)?)
    }

    fn open_orders_document() -> Result<String, Box<dyn Error>> {
        let binding = PostgresBinding::default().default_schema("shop");
        let selection = prepare_model(crate::shop::model()?, binding, "2026-03")?;
        let query = selection.wire_query(Order::filter(|o| o.status.eq("open")))?;
        Ok(serde_json::to_string_pretty(&query)?)
    }
    // /example

    let (_database, db) = shop::open().await;
    let document = open_orders_document().unwrap();
    assert_eq!(
        serde_json::from_str::<Json>(&document).unwrap(),
        json!({
            "target": "Order",
            "predicate": {"eq": {"path": "Order.status", "value": "open"}},
        })
    );
    let found = search(&db, &document).await.unwrap();
    let found: Vec<Json> = serde_json::from_str(&found).unwrap();
    let mut found: Vec<_> = found.iter().map(|order| &order["id"]).collect();
    found.sort_by_key(|id| id.as_i64());
    assert_eq!(found, [&json!(1), &json!(3)]);
}
