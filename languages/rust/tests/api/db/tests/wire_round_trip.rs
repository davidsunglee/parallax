//! A Wire read handed back as a Wire write: the editable inputs of a read
//! object, edited, replace that object, and with a new key insert a copy,
//! under each Storage Layout.

mod common;

use common::{adapter, binding};
use parallax::prelude::*;
use parallax::{
    Database, Representation, ScopedDatabase, Snapshot, Value, Wire, WireField, WireInputs,
    WireObject, WireObjectInput, WireQuery,
};
use parallax_fixture_db::{PINNED_POSTGRES, TestDatabase, provisioner};
use serde_json::json;

#[derive(ValueObject, Debug, Clone, PartialEq)]
pub struct Phone {
    pub kind: Option<String>,
    pub number: String,
}

#[derive(ValueObject, Debug, Clone, PartialEq)]
pub struct Address {
    pub street: String,
    pub city: Option<String>,
    pub phones: Vec<Phone>,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "orders", optimistic_locking(version: i32))]
#[parallax(one_to_many(lines: Line, join(id = order_id), order_by(id)))]
pub struct Order {
    #[parallax(primary_key)]
    pub id: i64,
    pub status: String,
    #[parallax(read_only)]
    pub channel: Option<String>,
    pub billing: Address,
    pub shipping: Option<Address>,
    pub tags: Vec<String>,
    pub previous: Vec<Address>,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "lines")]
pub struct Line {
    #[parallax(primary_key)]
    pub id: i64,
    pub order_id: i64,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "bookings", storage(document(column = "payload")))]
#[parallax(optimistic_locking(version: i32))]
pub struct Booking {
    #[parallax(primary_key)]
    pub id: i64,
    pub status: String,
    #[parallax(read_only)]
    pub channel: Option<String>,
    pub billing: Address,
    pub shipping: Option<Address>,
    pub tags: Vec<String>,
    pub previous: Vec<Address>,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "parcels", strategy = table_per_hierarchy, tag(column = "kind"))]
#[parallax(variants(Pallet))]
pub struct Parcel {
    #[parallax(primary_key)]
    pub id: i64,
    pub label: String,
    pub destination: Address,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(tag_value = "pallet")]
pub struct Pallet {
    #[parallax(parent)]
    pub parcel: Parcel,
    pub weight: i32,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "fares", temporality = transaction_time)]
pub struct Fare {
    #[parallax(primary_key)]
    pub id: i64,
    pub amount: i64,
}

fn model() -> TypedModel {
    TypedModel::builder()
        .entity::<Order>()
        .entity::<Line>()
        .entity::<Booking>()
        .entity::<Parcel>()
        .entity::<Pallet>()
        .entity::<Fare>()
        .build()
        .unwrap()
}

async fn root() -> (TestDatabase, ScopedDatabase) {
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    database
        .create_tables(model().domain_model(), binding())
        .await;
    let db = Database::connect(adapter(&database), model(), binding())
        .await
        .unwrap()
        .using_database_login();
    (database, db)
}

fn phone(number: &str) -> parallax::WireValueObjectInput {
    Wire::value_object().set("number", number)
}

fn billing() -> parallax::WireValueObjectInput {
    Wire::value_object().set("street", "1 Main St").set(
        "phones",
        vec![
            phone("555-0199"),
            Wire::value_object()
                .set("kind", "work")
                .set("number", "555-0198"),
        ],
    )
}

fn previous() -> parallax::WireValueObjectInput {
    Wire::value_object()
        .set("street", "2 Side St")
        .set("city", "Boston")
        .set("phones", Vec::<parallax::WireValueObjectInput>::new())
}

/// The editable inputs of an order whose billing address omits its city,
/// with no shipping address, and holding collections of scalars and of
/// value objects, in field order.
fn editable() -> WireInputs {
    WireInputs::default()
        .set("id", 1_i64)
        .set("status", "open")
        .set("tags", ["rush", "gift"])
        .set("billing", billing())
        .set("shipping", None::<parallax::WireValueObjectInput>)
        .set("previous", vec![previous()])
}

/// An order of `entity` holding [`editable`]'s inputs and a read-only
/// channel.
fn order(entity: &str) -> WireObjectInput {
    Wire::object(entity)
        .set("channel", "web")
        .set_all(editable())
}

/// The `entity` of key `id`, with what its `lines` reach where it has
/// them.
fn by_key(entity: &str, id: i64, lines: bool) -> WireQuery {
    let includes = if lines {
        json!([{ "segments": [{ "rel": format!("{entity}.lines") }] }])
    } else {
        json!([])
    };
    serde_json::from_value(json!({
        "target": entity,
        "predicate": { "eq": { "path": format!("{entity}.id"), "value": id } },
        "includes": includes
    }))
    .unwrap()
}

/// Inserts `entity`'s order of key 1, and where `lines`, a line of it.
async fn insert_order(db: &ScopedDatabase, entity: &str, lines: bool) {
    db.transact(async |tx| tx.insert(order(entity)).await.map(drop))
        .await
        .unwrap();
    if lines {
        db.transact(async |tx| {
            tx.insert(Wire::object("Line").set("id", 10_i64).set("orderId", 1_i64))
                .await
                .map(drop)
        })
        .await
        .unwrap();
    }
}

/// Inserts `entity`'s order, then reads it, replaces it from its editable
/// inputs with another status and inserts a copy of it under another key,
/// answering the replaced order and its copy.
async fn round_trip(
    db: &ScopedDatabase,
    entity: &str,
    lines: bool,
) -> (Snapshot<Wire>, Snapshot<Wire>) {
    insert_order(db, entity, lines).await;
    db.transact(async |tx| {
        let order = tx.find(by_key(entity, 1, lines)).one().await?;
        let read = order.to_wire();
        assert_eq!(read.editable_inputs(), editable());
        if lines {
            assert!(
                matches!(read.field("lines"), Some(WireField::ToMany(lines)) if lines.len() == 1)
            );
        }
        let fields = read.editable_inputs().set("status", "approved");
        tx.replace(order.edit(|draft| draft.set_all(fields)))
            .await?;
        tx.insert(Wire::object(entity).set_all(read.editable_inputs().set("id", 2_i64)))
            .await
            .map(drop)
    })
    .await
    .unwrap();
    (
        db.find(by_key(entity, 1, false)).await.unwrap(),
        db.find(by_key(entity, 2, false)).await.unwrap(),
    )
}

fn assert_round_tripped(replaced: &Snapshot<Wire>, copy: &Snapshot<Wire>) {
    let (replaced, copy) = (replaced.iter().next().unwrap(), copy.iter().next().unwrap());
    let (replaced, copy) = (replaced.to_wire(), copy.to_wire());
    assert_eq!(
        (
            replaced.get("status"),
            replaced.get("channel"),
            replaced.get("version")
        ),
        (
            Some(&Value::from("approved")),
            Some(&Value::from("web")),
            Some(&Value::from(2_i32))
        )
    );
    assert_eq!(
        (copy.get("status"), copy.get("channel"), copy.get("version")),
        (
            Some(&Value::from("open")),
            Some(&Value::Null),
            Some(&Value::from(1_i32))
        )
    );
    assert_eq!(
        copy.editable_inputs(),
        replaced
            .editable_inputs()
            .set("id", 2_i64)
            .set("status", "open")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reads_editable_inputs_replace_its_object_and_insert_a_copy_under_columns() {
    let (_database, db) = root().await;
    let (replaced, copy) = round_trip(&db, "Order", true).await;
    assert_round_tripped(&replaced, &copy);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reads_editable_inputs_replace_its_object_and_insert_a_copy_under_a_document_layout() {
    let (_database, db) = root().await;
    let (replaced, copy) = round_trip(&db, "Booking", false).await;
    assert_round_tripped(&replaced, &copy);
}

/// The Wire value of `snapshot`'s first root, which outlives the snapshot
/// and every node of it.
fn projected<R: Representation>(snapshot: Snapshot<R>) -> WireObject {
    let projection = snapshot.iter().next().unwrap().to_wire();
    drop(snapshot);
    projection
}

/// Asserts that `typed`, a Typed read's Wire value of `entity`'s order,
/// and a Wire read's are alike in value, serialized form, included lines
/// and editable inputs once their reads are gone.
async fn assert_projected_alike(
    db: &ScopedDatabase,
    typed: &WireObject,
    entity: &str,
    lines: bool,
) {
    let wire = projected(db.find(by_key(entity, 1, lines)).await.unwrap());
    assert_eq!(*typed, wire);
    assert_eq!(
        serde_json::to_value(typed).unwrap(),
        serde_json::to_value(&wire).unwrap()
    );
    for read in [typed, &wire] {
        assert_eq!(read.editable_inputs(), editable());
        let held = match read.field("lines") {
            Some(WireField::ToMany(held)) => Some(held.len()),
            _ => None,
        };
        assert_eq!(held, lines.then_some(1));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn typed_and_wire_reads_project_alike_after_their_reads_are_dropped_under_columns() {
    let (_database, db) = root().await;
    insert_order(&db, "Order", true).await;
    let typed = projected(
        db.find(Order::filter(|o| o.id.eq(1)).include(OrderFields::lines))
            .await
            .unwrap(),
    );
    assert_projected_alike(&db, &typed, "Order", true).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn typed_and_wire_reads_project_alike_after_their_reads_are_dropped_under_a_document_layout()
{
    let (_database, db) = root().await;
    insert_order(&db, "Booking", false).await;
    let typed = projected(db.find(Booking::filter(|b| b.id.eq(1))).await.unwrap());
    assert_projected_alike(&db, &typed, "Booking", false).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subtypes_editable_inputs_hold_its_inherited_value_object_and_no_type() {
    let (_database, db) = root().await;
    let destination = Wire::value_object()
        .set("street", "3 Pier")
        .set("city", "Arlington")
        .set("phones", Vec::<parallax::WireValueObjectInput>::new());
    db.transact(async |tx| {
        tx.insert(
            Wire::object("Pallet")
                .set("id", 1_i64)
                .set("label", "fragile")
                .set("destination", destination.clone())
                .set("weight", 40_i32),
        )
        .await
        .map(drop)
    })
    .await
    .unwrap();
    let read = db
        .find(Wire::query("Parcel").eq("id", 1_i64))
        .one()
        .await
        .unwrap()
        .to_wire();
    let Some(WireField::ValueObject(Some(held))) = read.field("destination") else {
        panic!("the inherited value object reads as one: {read:?}");
    };
    assert_eq!(
        (held.get("street"), read.get("weight"), read.get("_type")),
        (
            Some(&Value::from("3 Pier")),
            Some(&Value::from(40_i32)),
            Some(&Value::from("Pallet"))
        )
    );
    assert_eq!(
        read.editable_inputs(),
        WireInputs::default()
            .set("id", 1_i64)
            .set("label", "fragile")
            .set("weight", 40_i32)
            .set("destination", destination)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_temporal_objects_editable_inputs_hold_no_interval_endpoint() {
    let (_database, db) = root().await;
    db.transact(async |tx| {
        tx.insert(Wire::object("Fare").set("id", 1_i64).set("amount", 90_i64))
            .await
            .map(drop)
    })
    .await
    .unwrap();
    db.transact(async |tx| {
        let fare = tx.find(Wire::query("Fare").eq("id", 1_i64)).one().await?;
        let read = fare.to_wire();
        assert!(read.temporal_bound("txStart").is_some());
        assert_eq!(
            read.editable_inputs(),
            WireInputs::default().set("id", 1_i64).set("amount", 90_i64)
        );
        let fields = read.editable_inputs().set("amount", 95_i64);
        tx.replace(fare.edit(|draft| draft.set_all(fields))).await
    })
    .await
    .unwrap();
    let read = db
        .find(Wire::query("Fare").eq("id", 1_i64))
        .one()
        .await
        .unwrap()
        .to_wire();
    assert_eq!(read.get("amount"), Some(&Value::from(95_i64)));
}
