//! The examples of the usage guide's chapter on writing.

mod common;
mod shop;

use common::stored_rows;
use parallax::prelude::*;
use parallax::{ErrorKind, Value};
use parallax_fixture_db::TestDatabase;
use shop::Order;

async fn order_rows(database: &TestDatabase) -> Vec<String> {
    let sql = "select id, customer_id, status, total, coalesce(note, '-'), version \
               from shop.orders order by id";
    stored_rows(database, sql).await
}

#[tokio::test]
async fn an_insert_stores_a_struct_under_a_key_of_its_sequence() {
    // example: writing-insert
    use parallax::prelude::*;
    use parallax::{ScopedDatabase, Timestamp};
    use rust_decimal::Decimal;

    use crate::shop::{Order, OrderLine};

    async fn place_order(
        db: &ScopedDatabase,
        customer_id: i64,
        total: Decimal,
    ) -> Result<i64, parallax::Error> {
        db.transact(async move |tx| {
            let id = tx.next_key::<Order>().await?;
            let order = Order {
                id,
                customer_id,
                status: "open".to_owned(),
                total,
                placed_at: Timestamp::now(),
                note: None,
            };
            tx.insert(order).await?;
            Ok(id)
        })
        .await
    }

    async fn remove_line(db: &ScopedDatabase, id: i64) -> Result<(), parallax::Error> {
        db.transact(async move |tx| {
            let line = tx.find(OrderLine::filter(|l| l.id.eq(id))).one().await?;
            tx.delete(&line).await
        })
        .await
    }
    // /example

    let (database, db) = shop::open().await;
    let before = Timestamp::now();
    let id = place_order(&db, 3, Decimal::new(42_00, 2)).await.unwrap();
    let after = Timestamp::now();
    assert_eq!(id, 1000);
    assert_eq!(order_rows(&database).await[3], "1000 3 open 42.00 - 1");
    let placed = db.find(Order::filter(|o| o.id.eq(id))).one().await.unwrap();
    assert!((before..=after).contains(&placed.placed_at));
    assert_eq!(place_order(&db, 3, Decimal::ONE).await.unwrap(), 1001);
    remove_line(&db, 11).await.unwrap();
    let lines = stored_rows(&database, "select id from shop.order_line order by id").await;
    assert_eq!(lines, ["10", "20", "30"]);
}

#[tokio::test]
async fn an_edited_value_is_read_and_then_written() {
    // example: writing-edit
    use parallax::ScopedDatabase;
    use parallax::prelude::*;

    use crate::shop::{Order, OrderFields, OrderRelationships};

    async fn approve(db: &ScopedDatabase, id: i64) -> Result<String, parallax::Error> {
        db.transact(async move |tx| {
            let query = Order::filter(|o| o.id.eq(id)).include(OrderFields::customer);
            let order = tx.find(query).one().await?;

            let approved = order.edit(|o| o.status.set("approved"));
            let status = &approved.value()?.status;
            let customer = approved.source().customer()?;
            let customer = customer.map_or("nobody".to_owned(), |c| c.name.clone());
            let message = format!("the order of {customer} is {status}");

            tx.amend(approved).await?;
            Ok(message)
        })
        .await
    }
    // /example

    let (database, db) = shop::open().await;
    let message = approve(&db, 3).await.unwrap();
    assert_eq!(message, "the order of Grace Hopper is approved");
    assert_eq!(
        order_rows(&database).await,
        [
            "1 1 open 120.00 - 1",
            "2 1 shipped 35.50 - 1",
            "3 2 approved 80.00 gift 2"
        ]
    );
    database
        .query("delete from shop.customer where id = 1")
        .await;
    let message = approve(&db, 2).await.unwrap();
    assert_eq!(message, "the order of nobody is approved");

    let order = db.find(Order::filter(|o| o.id.eq(1))).one().await.unwrap();
    let invalid = order.edit(|o| o.total.set(rust_decimal::Decimal::MAX));
    let refused = invalid.value().map(drop).unwrap_err();
    assert_eq!(refused.code(), "field-value-unstorable");
}

#[tokio::test]
async fn a_replacement_empties_the_nullable_fields_it_leaves_out() {
    // example: writing-replace
    use parallax::ScopedDatabase;
    use parallax::prelude::*;

    use crate::shop::Customer;

    async fn anonymize(db: &ScopedDatabase, id: i64) -> Result<(), parallax::Error> {
        db.transact(async move |tx| {
            let customer = tx.find(Customer::filter(|c| c.id.eq(id))).one().await?;
            tx.replace(customer.edit(|c| c.name.set("removed"))).await
        })
        .await
    }
    // /example

    let (database, db) = shop::open().await;
    anonymize(&db, 1).await.unwrap();
    let sql = "select name, email, address from shop.customer where id = 1";
    assert_eq!(stored_rows(&database, sql).await, ["removed null null"]);
}

#[tokio::test]
async fn a_write_that_states_a_version_is_refused_once_the_row_has_moved_on() {
    // example: writing-version
    use parallax::prelude::*;
    use parallax::{ScopedDatabase, Version};

    use crate::shop::Order;

    async fn order_form(
        db: &ScopedDatabase,
        id: i64,
    ) -> Result<(String, Version), parallax::Error> {
        let order = db.find(Order::filter(|o| o.id.eq(id))).one().await?;
        Ok((order.status.clone(), order.version()))
    }

    async fn save_status(
        db: &ScopedDatabase,
        id: i64,
        seen: Version,
        status: &str,
    ) -> Result<(), parallax::Error> {
        db.transact(async |tx| {
            let edit = Order::if_version(id, seen).edit(|o| o.status.set(status));
            tx.amend(edit).await
        })
        .await
    }
    // /example

    let (database, db) = shop::open().await;
    let (status, seen) = order_form(&db, 1).await.unwrap();
    assert_eq!(status, "open");
    save_status(&db, 1, seen, "approved").await.unwrap();
    let stale = save_status(&db, 1, seen, "cancelled").await.unwrap_err();
    assert_eq!(
        (stale.kind(), stale.code()),
        (ErrorKind::Precondition, "write-precondition-failed")
    );
    assert_eq!(order_rows(&database).await[0], "1 1 approved 120.00 - 2");
}

#[tokio::test]
async fn a_price_is_written_from_a_day_on_and_for_a_while() {
    // example: writing-prices
    use parallax::prelude::*;
    use parallax::{AsOf, ScopedDatabase, Timestamp};
    use rust_decimal::Decimal;

    use crate::shop::Price;

    async fn launch(
        db: &ScopedDatabase,
        sku: &str,
        amount: Decimal,
        from: Timestamp,
    ) -> Result<(), parallax::Error> {
        db.transact(async |tx| {
            let price = Price {
                sku: sku.to_owned(),
                amount,
            };
            tx.insert(price).valid_from(from).await?;
            Ok(())
        })
        .await
    }

    async fn discount(
        db: &ScopedDatabase,
        sku: &str,
        amount: Decimal,
        from: Timestamp,
        until: Timestamp,
    ) -> Result<(), parallax::Error> {
        db.transact(async |tx| {
            let query = Price::filter(|p| p.sku.eq(sku)).valid_time(AsOf(from));
            let price = tx.find(query).one().await?;
            tx.amend(price.edit(|p| p.amount.set(amount)))
                .until(until)
                .await
        })
        .await
    }
    // /example

    let (database, db) = shop::open().await;
    let day = |day: &str| format!("{day}T00:00:00Z").parse::<Timestamp>().unwrap();
    let [june, july, august] = ["2026-06-01", "2026-07-01", "2026-08-01"].map(day);
    let [full, reduced] = [9_00, 7_00].map(|cents| Decimal::new(cents, 2));
    launch(&db, "ink", full, june).await.unwrap();
    discount(&db, "ink", reduced, july, august).await.unwrap();
    let sql = "select amount, to_char(from_z at time zone 'utc', 'MM-DD'), \
               to_char(thru_z at time zone 'utc', 'MM-DD') from shop.price \
               where sku = 'ink' and out_z = 'infinity' order by from_z";
    assert_eq!(
        stored_rows(&database, sql).await,
        ["9.00 06-01 07-01", "7.00 07-01 08-01", "9.00 08-01 null"]
    );
}

#[tokio::test]
async fn a_change_document_is_written_through_wire() {
    // example: writing-wire
    use std::error::Error;

    use parallax::{ScopedDatabase, Version, Wire, WireInputs, WireObject};

    async fn add_order(db: &ScopedDatabase, document: &str) -> Result<WireObject, Box<dyn Error>> {
        let fields: WireInputs = serde_json::from_str(document)?;
        let row = Wire::object("Order").set_all(fields);
        let order = db
            .transact(async |tx| Ok::<_, parallax::Error>(tx.insert(row.clone()).await?.to_wire()))
            .await?;
        Ok(order)
    }

    async fn change_order(
        db: &ScopedDatabase,
        id: i64,
        seen: Version,
        document: &str,
    ) -> Result<(), Box<dyn Error>> {
        let fields: WireInputs = serde_json::from_str(document)?;
        db.transact(async |tx| {
            let order = Wire::if_version("Order", id, seen);
            tx.amend(order.edit(|o| o.set_all(fields.clone()))).await
        })
        .await?;
        Ok(())
    }
    // /example

    let (database, db) = shop::open().await;
    let document = r#"{
        "customerId": 3,
        "status": "open",
        "total": "9.00",
        "placedAt": "2026-03-09T08:00:00.000000Z"
    }"#;
    let order = add_order(&db, document).await.unwrap();
    assert_eq!(order.get("id"), Some(&Value::Int64(1000)));
    assert_eq!(order_rows(&database).await[3], "1000 3 open 9.00 - 1");

    let document = r#"{"note": "by phone"}"#;
    let seen = db.find(Order::filter(|o| o.id.eq(1000))).one().await;
    let seen = seen.unwrap().version();
    change_order(&db, 1000, seen, document).await.unwrap();
    assert_eq!(
        order_rows(&database).await[3],
        "1000 3 open 9.00 by phone 2"
    );
    let stale = change_order(&db, 1000, seen, document).await.unwrap_err();
    let stale = stale.downcast::<parallax::Error>().unwrap();
    assert_eq!(stale.kind(), ErrorKind::Precondition);
}
