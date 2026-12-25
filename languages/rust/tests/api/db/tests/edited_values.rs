//! The value an edit derives, read as the struct or Wire row it holds, and
//! the write the same value is.

mod common;

use allocation_counter::measure;
use common::{AppError, TestDatabase, adapter, binding, failure, log_writes, logged_writes};
use parallax::prelude::*;
use parallax::{
    Database, Edited, EntityRow, ErrorKind, Latest, Node, ScopedDatabase, TemporalBound, Timestamp,
    Value, Wire, WireDraft, WireInputs, WireObject, WireQuery,
};
use parallax_fixture_db::{PINNED_POSTGRES, provisioner};
use serde_json::{Value as Json, json};

#[derive(Entity, Debug)]
#[parallax(table = "customer")]
#[parallax(one_to_many(orders: Order, join(id = customer_id), order_by(id)))]
pub struct Customer {
    #[parallax(primary_key)]
    pub id: i64,
    pub name: String,
}

/// A value object that is not `Clone`, which no edit asks of a field.
#[derive(ValueObject, Debug, PartialEq)]
pub struct Address {
    pub city: String,
    pub street: Option<String>,
}

#[derive(Entity, Debug)]
#[parallax(table = "orders", optimistic_locking(version: i32))]
#[parallax(reverse_of(customer: Customer.orders))]
pub struct Order {
    #[parallax(primary_key)]
    pub id: i64,
    pub customer_id: i64,
    pub status: String,
    pub note: Option<String>,
    pub weight: Option<f64>,
    pub shipped_to: Option<Address>,
}

#[derive(Entity, Debug)]
#[parallax(table = "price", temporality = bitemporal)]
pub struct Price {
    #[parallax(primary_key)]
    pub id: i64,
    pub amount: i64,
}

#[derive(Entity, Debug)]
#[parallax(table = "vehicle", strategy = table_per_hierarchy, tag(column = "kind"))]
#[parallax(optimistic_locking(version: i32))]
#[parallax(variants(Car))]
pub struct Vehicle {
    #[parallax(primary_key)]
    pub id: i64,
    pub name: String,
}

#[derive(Entity, Debug)]
#[parallax(tag_value = "car")]
pub struct Car {
    #[parallax(parent)]
    pub vehicle: Vehicle,
    pub doors: Option<i32>,
}

fn model() -> TypedModel {
    TypedModel::builder()
        .entity::<Customer>()
        .entity::<Order>()
        .entity::<Price>()
        .entity::<Vehicle>()
        .entity::<Car>()
        .build()
        .unwrap()
}

/// Ada's order 10 at version 1, price 7 holding 9 from January 2024, and a
/// car. The order's writes are logged.
async fn database() -> (TestDatabase, ScopedDatabase) {
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    database
        .create_tables(model().domain_model(), binding())
        .await;
    database
        .query(
            "insert into px.customer (id, name) values (1, 'Ada'), (2, 'Grace'); \
             insert into px.orders \
             (id, customer_id, status, note, weight, shipped_to, version) values \
             (10, 1, 'open', 'gift', 2.5, '{\"city\": \"Oslo\", \"street\": \"Karl Johan\"}', 1); \
             insert into px.price (id, amount, from_z, thru_z, in_z, out_z) values \
             (7, 9, '2024-01-01Z', 'infinity', '2024-01-01Z', 'infinity'); \
             insert into px.vehicle (id, kind, name, doors, version) values \
             (1, 'car', 'coupe', 2, 1)",
        )
        .await;
    log_writes(&database, "px.orders").await;
    let db = Database::connect(adapter(&database), model(), binding())
        .await
        .unwrap()
        .using_database_login();
    (database, db)
}

/// The stored order as `customer status note weight city version`.
async fn stored(database: &TestDatabase) -> String {
    let orders = common::stored_rows(
        database,
        "select customer_id, status, note, weight, shipped_to->>'city', version \
         from px.orders where id = 10",
    );
    orders.await.remove(0)
}

fn january() -> Timestamp {
    "2024-01-01T00:00:00Z".parse().unwrap()
}

fn json_of(object: &WireObject) -> Json {
    serde_json::to_value(object).unwrap()
}

/// Each member of `after` that `before` holds another value for.
fn changed(before: &Json, after: &Json) -> Json {
    let (before, after) = (before.as_object().unwrap(), after.as_object().unwrap());
    assert!(before.keys().eq(after.keys()));
    after
        .iter()
        .filter(|(member, value)| before[*member] != **value)
        .map(|(member, value)| (member.clone(), value.clone()))
        .collect()
}

const USAGE: ErrorKind = ErrorKind::Usage;

#[tokio::test(flavor = "multi_thread")]
async fn a_typed_edit_derives_a_value_and_leaves_its_source() {
    let (_database, db) = database().await;
    let order = db
        .find(Order::all().include(OrderFields::customer))
        .one()
        .await
        .unwrap();
    let before = json_of(&order.to_wire());
    let edited = order.edit(|o| {
        o.customer_id.set(2);
        o.note.set(None);
        o.shipped_to.set(Some(Address {
            city: "Bergen".to_owned(),
            street: None,
        }));
    });
    let value: &Order = edited.value().unwrap();
    assert_eq!((value.id, value.customer_id), (10, 2));
    assert_eq!((&*value.status, &value.note), ("open", &None));
    assert_eq!(value.weight, Some(2.5));
    let shipped_to = value.shipped_to.as_ref().unwrap();
    assert_eq!((&*shipped_to.city, &shipped_to.street), ("Bergen", &None));

    assert_eq!(
        (order.customer_id, order.note.as_deref()),
        (1, Some("gift"))
    );
    assert_eq!(json_of(&order.to_wire()), before);
    let source: &Node<Order> = edited.source();
    assert_eq!(source.version().to_string(), "1");
    assert_eq!(source.customer().unwrap().unwrap().name, "Ada");

    let wire = edited.to_wire().unwrap();
    assert!(
        wire.field("customer").is_none(),
        "the source keeps its views"
    );
    let without_views = order.edit(|_| {}).to_wire().unwrap();
    assert_eq!(
        changed(&json_of(&without_views), &json_of(&wire)),
        json!({
            "customerId": 2,
            "note": null,
            "shippedTo": {"city": "Bergen"},
        })
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wire_edit_derives_a_value_and_leaves_its_source() {
    let (_database, db) = database().await;
    let query: WireQuery = serde_json::from_value(json!({
        "target": "Order",
        "predicate": { "true": {} },
        "includes": [{ "segments": [{ "rel": "Order.customer" }] }],
    }))
    .unwrap();
    let order = db.find(query).one().await.unwrap();
    let edited = order.edit(|row| {
        row.set("customerId", 2_i64);
        row.set("shippedTo", Wire::value_object().set("city", "Bergen"));
    });
    let row: &EntityRow = edited.value().unwrap();
    assert_eq!(row.values().count(), order.values().count());
    let wire = edited.to_wire().unwrap();
    assert_eq!(wire.get("customerId"), Some(&Value::Int64(2)));
    assert_eq!(wire.get("version"), Some(&Value::Int32(1)));
    let without_views = order.edit(|_| {}).to_wire().unwrap();
    assert_eq!(
        changed(&json_of(&without_views), &json_of(&wire)),
        json!({"customerId": 2, "shippedTo": {"city": "Bergen"}})
    );
    assert_eq!(order.to_wire().get("customerId"), Some(&Value::Int64(1)));
    let customer = edited.source().one("customer").unwrap().unwrap();
    assert_eq!(customer.to_wire().get("name").unwrap(), &"Ada".into());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_edited_value_outlives_the_nodes_it_was_derived_from() {
    let (_database, db) = database().await;
    let edited = {
        let orders = db
            .find(Order::all().include(OrderFields::customer))
            .await
            .unwrap();
        orders.first().unwrap().edit(|o| o.status.set("shipped"))
    };
    assert_eq!(edited.value().unwrap().status, "shipped");
    assert_eq!(edited.source().status, "open");
    assert_eq!(edited.source().customer().unwrap().unwrap().id, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_further_edit_keeps_what_was_assigned_and_the_last_value_of_each_field() {
    let (_database, db) = database().await;
    let order = db.find(Order::all()).one().await.unwrap();
    let first = order.edit(|o| {
        o.status.set("packed");
        o.weight.set(3.0);
    });
    let second = first.edit(|o| {
        o.status.set("shipped");
        o.note.set(None);
    });
    let value = first.value().unwrap();
    assert_eq!(
        (&*value.status, value.note.as_deref()),
        ("packed", Some("gift"))
    );
    let value = second.value().unwrap();
    assert_eq!((&*value.status, value.weight), ("shipped", Some(3.0)));
    assert_eq!(value.note, None);
    assert_eq!(second.source().status, "open");

    let row = db.find(Wire::query("Order")).one().await.unwrap();
    let second = row
        .edit(|row| {
            row.set("status", "packed");
            row.set("weight", 3.0);
        })
        .edit(|row| row.set("status", "shipped"));
    let wire = second.to_wire().unwrap();
    assert_eq!(wire.get("status").unwrap(), &"shipped".into());
    assert_eq!(wire.get("weight"), Some(&Value::Float64(3.0)));
}

/// A closure is handed the draft it fills, which it may overwrite whole.
#[tokio::test(flavor = "multi_thread")]
async fn a_draft_a_further_edit_overwrites_takes_back_no_earlier_assignment() {
    let (database, db) = database().await;
    db.transact(async |tx| {
        let order = tx.find(Order::all()).one().await?;
        let edited = order.edit(|o| o.status.set("packed")).edit(|o| {
            *o = OrderDraft::default();
            o.note.set(None);
        });
        let value = edited.value()?;
        assert_eq!((&*value.status, &value.note), ("packed", &None));
        tx.amend(edited).await?;

        let row = tx.find(Wire::query("Order")).one().await?;
        let edited = row.edit(|row| row.set("weight", 3.0)).edit(|row| {
            *row = WireDraft::default();
            row.set("customerId", 2_i64);
        });
        assert_eq!(edited.to_wire()?.get("weight"), Some(&Value::Float64(3.0)));
        tx.amend(edited).await?;

        let car = tx.find(Car::all()).one().await?;
        let edited = car.edit(|c| c.name.set("roadster")).edit(|c| {
            c.vehicle = VehicleDraft::default();
            c.doors.set(4);
        });
        let value = edited.value()?;
        assert_eq!((&*value.name, value.doors), ("roadster", Some(4)));
        tx.amend(edited).await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(stored(&database).await, "2 packed null 3 Oslo 3");
    let vehicles = "select name, doors from px.vehicle";
    assert_eq!(
        common::stored_rows(&database, vehicles).await,
        ["roadster 4"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_edited_value_is_projected_without_building_its_struct() {
    let (_database, db) = database().await;
    let order = db.find(Order::all()).one().await.unwrap();
    let projected = order.edit(|o| o.status.set("packed"));
    let projection = measure(|| drop(projected.to_wire()));
    let read = order.edit(|o| o.status.set("packed"));
    let reading = measure(|| {
        assert_eq!(read.value().unwrap().status, "packed");
        drop(read.to_wire());
    });
    assert!(
        projection.count_total < reading.count_total,
        "{} {}",
        projection.count_total,
        reading.count_total
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_node_read_beside_an_invalid_root_derives_an_edited_value() {
    let (database, db) = database().await;
    database
        .query("insert into px.customer (id, name) values (3, 'Lin')")
        .await;
    common::store_null(&database, "customer", "name", 3).await;
    let customers = db.find(Customer::all()).checked().await.unwrap();
    let ada = customers
        .iter()
        .filter_map(Result::ok)
        .find(|customer| customer.id == 1)
        .unwrap();
    let edited = ada.edit(|c| c.name.set("Ada Lovelace"));
    let value = edited.value().unwrap();
    assert_eq!((value.id, &*value.name), (1, "Ada Lovelace"));
    assert_eq!(edited.source().name, "Ada");
}

/// A replacement resets every field its edit leaves unassigned, so one an
/// edit forgot would be stored as null.
#[tokio::test(flavor = "multi_thread")]
async fn a_replacement_keeps_each_field_an_edit_assigned_the_value_it_held() {
    let (database, db) = database().await;
    db.transact(async |tx| {
        let order = tx.find(Order::all()).one().await?;
        let kept = order.edit(|o| {
            o.customer_id.set(1);
            o.status.set("open");
            o.note.set("gift");
        });
        tx.replace(kept.edit(|o| o.status.set("shipped"))).await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(stored(&database).await, "1 shipped gift null null 2");

    db.transact(async |tx| {
        let order = tx.find(Wire::query("Order")).one().await?;
        let kept = order.edit(|row| {
            row.set("customerId", 1_i64);
            row.set("status", "shipped");
            row.set("note", "gift");
        });
        tx.replace(kept.edit(|row| row.set("weight", 4.0))).await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(stored(&database).await, "1 shipped gift 4 null 3");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_amendment_writes_exactly_what_the_value_was_assigned() {
    let (database, db) = database().await;
    db.transact(async |tx| {
        let order = tx.find(Order::all()).one().await?;
        let edited = order
            .edit(|o| o.status.set("packed"))
            .edit(|o| o.status.set("shipped"))
            .edit(|o| o.note.set(None));
        assert_eq!(edited.value()?.status, "shipped");
        tx.amend(edited.clone()).await?;
        assert_eq!(edited.source().status, "open");
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(stored(&database).await, "1 shipped null 2.5 Oslo 2");
    let writes = logged_writes(&database).await;
    assert_eq!(writes.len(), 1, "{writes:?}");
    for (column, assigned) in [
        ("status", true),
        ("note", true),
        ("customer_id", false),
        ("weight", false),
        ("shipped_to", false),
    ] {
        assert_eq!(writes[0].contains(column), assigned, "{column}: {writes:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_free_edit_is_a_value_of_its_own_that_writes_nothing() {
    let (database, db) = database().await;
    db.transact(async |tx| {
        let order = tx.find(Order::all()).one().await?;
        let edited = order.edit(|_| {});
        assert_eq!(json_of(&edited.to_wire()?), json_of(&order.to_wire()));
        assert!(!std::ptr::eq(edited.value()?, &raw const *order));
        tx.amend(edited).await?;
        let row = tx.find(Wire::query("Order")).one().await?;
        let edited = row.edit(|_| {});
        assert_eq!(edited.value()?, &*row);
        tx.amend(edited).await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(logged_writes(&database).await, Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_edit_only_written_derives_no_value() {
    let (_database, db) = database().await;
    db.transact(async |tx| {
        let order = tx.find(Order::all()).one().await?;
        let row = tx.find(Wire::query("Order")).one().await?;
        let unread = measure(|| {
            drop(tx.amend(order.edit(|_| {})));
            drop(tx.amend(row.edit(|_| {})));
        });
        assert_eq!(unread.count_total, 0);
        let edited = order.edit(|_| {});
        let first = measure(|| assert_eq!(edited.value().unwrap().status, "open"));
        assert_ne!(first.count_total, 0);
        let again = measure(|| assert_eq!(edited.value().unwrap().status, "open"));
        assert_eq!(again.count_total, 0);
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_edit_of_an_abstract_position_keeps_the_concrete_row() {
    let (database, db) = database().await;
    db.transact(async |tx| {
        let vehicle = tx.find(Vehicle::all()).one().await?;
        let edited: Edited<Vehicle> = vehicle.edit(|v| v.name.set("roadster"));
        assert_eq!(edited.value()?.name, "roadster");
        assert_eq!(edited.to_wire()?.get("doors"), Some(&Value::Int32(2)));
        assert_eq!(edited.source().name, "coupe");
        tx.amend(edited).await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    let vehicles = "select kind, name, doors, version from px.vehicle";
    assert_eq!(
        common::stored_rows(&database, vehicles).await,
        ["car roadster 2 2"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_edit_of_an_inserted_versioned_object_reads_and_writes() {
    let (database, db) = database().await;
    db.transact(async |tx| {
        let inserted = tx
            .insert(Order {
                id: 11,
                customer_id: 2,
                status: "open".to_owned(),
                note: None,
                weight: None,
                shipped_to: None,
            })
            .await?;
        let edited = inserted
            .edit(|o| o.status.set("packed"))
            .edit(|o| o.note.set("fragile"));
        let value = edited.value()?;
        assert_eq!((value.id, &*value.status), (11, "packed"));
        assert_eq!(value.note.as_deref(), Some("fragile"));
        assert_eq!(edited.source().status, "open");
        assert_eq!(
            edited.to_wire()?.get("version"),
            edited.source().to_wire().get("version")
        );
        tx.amend(edited).await?;

        let inserted = tx
            .insert(
                Wire::object("Order").set_all(
                    WireInputs::default()
                        .set("id", 12_i64)
                        .set("customerId", 2_i64)
                        .set("status", "open"),
                ),
            )
            .await?;
        let edited = inserted.edit(|row| row.set("status", "packed"));
        assert_eq!(edited.to_wire()?.get("status").unwrap(), &"packed".into());
        assert_eq!(inserted.to_wire().get("status").unwrap(), &"open".into());
        tx.replace(edited.edit(|row| row.set("customerId", 1_i64)))
            .await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    let orders = "select id, customer_id, status, note from px.orders where id > 10 order by id";
    assert_eq!(
        common::stored_rows(&database, orders).await,
        ["11 2 packed fragile", "12 1 packed null"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_edit_of_an_inserted_temporal_object_states_no_milestone() {
    let (database, db) = database().await;
    db.transact(async |tx| {
        let inserted = tx
            .insert(Price { id: 8, amount: 1 })
            .valid_from(january())
            .await?;
        let edited = inserted.edit(|p| p.amount.set(2));
        assert_eq!((edited.value()?.amount, edited.source().amount), (2, 1));
        assert_eq!(
            json_of(&edited.to_wire()?),
            json!({"id": 8, "amount": 2, "validStart": null, "validEnd": null,
                   "txStart": null, "txEnd": null})
        );
        assert!(format!("{edited:?}").contains("amount"));
        tx.amend(edited).await?;

        let inserted = tx
            .insert(Wire::object("Price").set("id", 9_i64).set("amount", 1_i64))
            .valid_from(january())
            .await?;
        let edited = inserted.edit(|row| row.set("amount", 2_i64));
        assert!(edited.value()?.intervals().is_none());
        assert_eq!(edited.to_wire()?.get("amount"), Some(&Value::Int64(2)));
        tx.amend(edited).await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    let prices = "select id, amount from px.price where id > 7 order by id";
    assert_eq!(common::stored_rows(&database, prices).await, ["8 2", "9 2"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_edit_of_a_read_milestone_keeps_its_bounds() {
    let (_database, db) = database().await;
    let price = db
        .find(Price::all().valid_time(Latest))
        .one()
        .await
        .unwrap();
    let edited = price.edit(|p| p.amount.set(10));
    assert_eq!(edited.value().unwrap().amount, 10);
    assert_eq!(edited.source().valid_start(), january());
    assert_eq!(edited.source().tx_end(), TemporalBound::Infinity);
    let bounds = |object: &WireObject| {
        let bound = |name| object.temporal_bound(name);
        ["validStart", "validEnd", "txStart", "txEnd"].map(|name| bound(name).unwrap())
    };
    assert_eq!(bounds(&edited.to_wire().unwrap()), bounds(&price.to_wire()));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_edit_no_write_admits_answers_the_write_s_refusal_wherever_it_is_read() {
    let (database, db) = database().await;
    db.transact(async |tx| {
        let order = tx.find(Order::all()).one().await?;
        let unstorable = order.edit(|o| {
            o.status.set("packed");
            o.weight.set(f64::NAN);
        });
        let unread = unstorable.clone();
        let expected = (USAGE, "field-value-unstorable");
        assert_eq!(failure(unstorable.value()), expected);
        assert_eq!(failure(unstorable.to_wire()), expected);
        assert!(format!("{unstorable:?}").contains(expected.1));
        let repaired = unstorable.edit(|o| o.weight.set(4.0));
        let value = repaired.value()?;
        assert_eq!((&*value.status, value.weight), ("packed", Some(4.0)));
        for edited in [unstorable, unread] {
            assert_eq!(failure(tx.amend(edited).await), expected);
        }

        let row = tx.find(Wire::query("Order")).one().await?;
        for (field, value, code) in [
            ("colour", Value::Int64(1), "write-name-undeclared"),
            ("id", Value::Int64(9), "write-attribute-not-assignable"),
            (
                "version",
                Value::Int32(9),
                "framework-owned-member-assigned",
            ),
            ("status", Value::Null, "write-required-attribute-missing"),
            ("status", Value::Int64(1), "neutral-literal-type-mismatch"),
        ] {
            let edited = row.edit(|row| row.set(field, value.clone()));
            let [unread, projected] = [edited.clone(), edited.clone()];
            assert_eq!(failure(edited.value()), (USAGE, code), "{field}");
            assert_eq!(failure(projected.to_wire()), (USAGE, code), "{field}");
            for edited in [edited, projected, unread] {
                let amendment = tx.amend(edited);
                assert_eq!(failure(amendment.await), (USAGE, code), "{field}");
            }
        }
        tx.amend(repaired).await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(stored(&database).await, "1 packed gift 4 Oslo 2");
}
