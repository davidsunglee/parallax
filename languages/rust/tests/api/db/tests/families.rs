mod common;

use common::{
    AppError, TestDatabase, adapter, app_failure, binding, drained, drained_checked, failure,
    log_writes, store_literal, store_null,
};
use parallax::prelude::*;
use parallax::{
    Concurrency, Database, ErrorKind, InvalidRoot, RejectedValue, ScopedDatabase, Snapshot, Value,
    Version, Wire, WireField, WireQuery,
};
use parallax_fixture_db::{PINNED_POSTGRES, provisioner};

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "vehicle", strategy = table_per_hierarchy, tag(column = "kind"))]
#[parallax(optimistic_locking(version: i32))]
#[parallax(variants(Car, Truck))]
pub struct Vehicle {
    #[parallax(primary_key)]
    pub id: i64,
    pub name: String,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(tag_value = "car")]
pub struct Car {
    #[parallax(parent)]
    pub vehicle: Vehicle,
    pub doors: Option<i32>,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(role = abstract_subtype, variants(Truck))]
pub struct Commercial {
    #[parallax(parent)]
    pub vehicle: Vehicle,
    pub fleet: Option<i64>,
}

/// A position the model composes no concrete subtype below.
#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(role = abstract_subtype)]
pub struct Service {
    #[parallax(parent)]
    pub vehicle: Vehicle,
    pub route: Option<i64>,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(tag_value = "truck")]
pub struct Truck {
    #[parallax(parent)]
    pub commercial: Commercial,
    pub axles: Option<i32>,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "pet", strategy = table_per_hierarchy, tag(column = "kind"))]
#[parallax(variants(Cat, Dog))]
pub struct Pet {
    #[parallax(primary_key)]
    pub id: i64,
    pub name: String,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(tag_value = "dog")]
pub struct Dog {
    #[parallax(parent)]
    pub pet: Pet,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(tag_value = "cat")]
pub struct Cat {
    #[parallax(parent)]
    pub pet: Pet,
    pub tag: Option<String>,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "publication", persistence = read_only)]
#[parallax(strategy = table_per_hierarchy, tag(column = "kind"))]
#[parallax(variants(Magazine))]
pub struct Publication {
    #[parallax(primary_key)]
    pub id: i64,
    pub title: String,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(tag_value = "magazine")]
pub struct Magazine {
    #[parallax(parent)]
    pub publication: Publication,
    pub issue: Option<i32>,
}

fn model() -> TypedModel {
    TypedModel::builder()
        .entity::<Vehicle>()
        .entity::<Car>()
        .entity::<Truck>()
        .entity::<Commercial>()
        .entity::<Service>()
        .entity::<Pet>()
        .entity::<Dog>()
        .entity::<Cat>()
        .entity::<Publication>()
        .entity::<Magazine>()
        .build()
        .unwrap()
}

/// A database holding a car and a truck at version 1 in the shared vehicle
/// table, whose writes are logged.
async fn database() -> TestDatabase {
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    database
        .create_tables(model().domain_model(), binding())
        .await;
    database
        .query(
            "insert into px.vehicle (id, kind, name, version, doors, axles) values \
             (1, 'car', 'coupe', 1, 2, null), (2, 'truck', 'hauler', 1, null, 3)",
        )
        .await;
    log_writes(&database, "px.vehicle").await;
    database
}

async fn scope(database: &TestDatabase) -> ScopedDatabase {
    Database::connect(adapter(database), model(), binding())
        .await
        .unwrap()
        .using_database_login()
}

async fn vehicles(database: &TestDatabase) -> Vec<String> {
    database
        .query(
            "select concat_ws(' ', id, kind, name, version, coalesce(doors::text, '-'), \
             coalesce(axles::text, '-')) from px.vehicle order by id",
        )
        .await
        .into_iter()
        .filter_map(|row| row.into_iter().next().flatten())
        .collect()
}

fn car(id: i64, name: &str, doors: Option<i32>) -> Car {
    Car {
        vehicle: Vehicle {
            id,
            name: name.to_owned(),
        },
        doors,
    }
}

fn version(version: u64) -> Version {
    version.to_string().parse().unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_concrete_subtype_reads_and_writes_only_its_own_rows_of_the_shared_table() {
    let database = database().await;
    let db = scope(&database).await;
    let cars = db.find(Car::all()).await.unwrap();
    assert_eq!(
        cars.iter().map(|car| (*car).clone()).collect::<Vec<_>>(),
        [car(1, "coupe", Some(2))]
    );
    assert_eq!(cars.iter().next().unwrap().version(), version(1));
    assert!(
        db.find(Car::filter(|c| c.id.eq(2)))
            .await
            .unwrap()
            .is_empty()
    );
    db.transact(async |tx| {
        tx.insert(car(3, "sedan", Some(4))).await?;
        let coupe = tx.find(Car::filter(|c| c.id.eq(1))).one().await?;
        tx.amend(coupe.edit(|c| c.name.set("roadster".to_owned())))
            .await?;
        let truck = tx.find(Truck::all()).one().await?;
        tx.delete(&truck).await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(
        common::logged_writes(&database).await,
        [
            "insert into px.vehicle(id, kind, name, version, doors) values ($1, $2, $3, $4, $5)",
            "update px.vehicle set name = $1, version = $2 where id = $3 and kind = $4 and version = $5",
            "delete from px.vehicle where id = $1 and kind = $2 and version = $3",
        ]
    );
    assert_eq!(
        vehicles(&database).await,
        ["1 car roadster 2 2 -", "3 car sedan 1 4 -"]
    );
}

/// Each node's variant, with the field only that variant holds.
fn variants(nodes: &Snapshot<Vehicle>) -> Vec<(i64, String)> {
    nodes
        .iter()
        .map(|vehicle| match vehicle.variant() {
            VehicleVariant::Car(car) => (car.id, format!("car with {:?} doors", car.doors)),
            VehicleVariant::Truck(truck) => {
                (truck.id, format!("truck with {:?} axles", truck.axles))
            }
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_abstract_root_reads_each_row_as_a_node_of_its_concrete_variant() {
    let database = database().await;
    let db = scope(&database).await;
    let vehicles = db
        .find(Vehicle::all().order_by(|v| v.id.asc()))
        .await
        .unwrap();
    assert_eq!(
        vehicles
            .iter()
            .map(|vehicle| ((*vehicle).clone(), vehicle.version()))
            .collect::<Vec<_>>(),
        [
            (
                Vehicle {
                    id: 1,
                    name: "coupe".to_owned()
                },
                version(1)
            ),
            (
                Vehicle {
                    id: 2,
                    name: "hauler".to_owned()
                },
                version(1)
            ),
        ]
    );
    assert_eq!(
        variants(&vehicles),
        [
            (1, "car with Some(2) doors".to_owned()),
            (2, "truck with Some(3) axles".to_owned())
        ]
    );
    let commercial = db.find(Commercial::all()).one().await.unwrap();
    assert_eq!((commercial.id, commercial.fleet), (2, None));
    let CommercialVariant::Truck(truck) = commercial.variant();
    assert_eq!(
        (truck.name.as_str(), truck.version()),
        ("hauler", version(1))
    );
    let wire = db.find(Wire::query("Vehicle")).await.unwrap();
    let mut observed = wire
        .iter()
        .map(|node| {
            let wire = node.to_wire();
            let shown = |name| match wire.field(name) {
                Some(WireField::Scalar(value)) => format!("{value:?}"),
                _ => "absent".to_owned(),
            };
            [
                shown("id"),
                shown("_type"),
                shown("doors"),
                shown("axles"),
                shown("kind"),
            ]
        })
        .collect::<Vec<_>>();
    observed.sort();
    assert_eq!(
        observed,
        [
            [
                "Int64(1)",
                r#"String("Car")"#,
                "Int32(2)",
                "absent",
                "absent"
            ],
            [
                "Int64(2)",
                r#"String("Truck")"#,
                "absent",
                "Int32(3)",
                "absent"
            ],
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_row_whose_tag_names_no_concrete_fails_an_abstract_read_and_no_concrete_one() {
    let database = database().await;
    database
        .query("insert into px.vehicle (id, kind, name, version) values (3, 'car', 'shuttle', 1)")
        .await;
    store_literal(&database, "vehicle", "kind", 3, "'bus'").await;
    let db = scope(&database).await;
    let error = db.find(Vehicle::all()).await.unwrap_err();
    let unknown = (ErrorKind::InvalidData, "stored-data-family-tag-unknown");
    assert_eq!((error.kind(), error.code()), unknown);
    assert!(!error.to_string().contains("bus"), "{error}");
    let page = db.page(Vehicle::all(), 2).await.unwrap();
    assert_eq!(
        (
            page.iter().map(|vehicle| vehicle.id).collect::<Vec<_>>(),
            page.has_next()
        ),
        (vec![1, 2], true),
        "a page neither classifies nor publishes its lookahead root"
    );
    assert_eq!(failure(db.page(Vehicle::all(), 2).offset(2).await), unknown);
    assert_eq!(db.find(Car::all()).await.unwrap().len(), 1);
    assert_eq!(db.find(Commercial::all()).await.unwrap().len(), 1);
}

/// A database holding, by id, a car, a truck, a bus, whose tag names no
/// concrete subtype, and a second car.
async fn with_a_bus() -> TestDatabase {
    let database = database().await;
    database
        .query("insert into px.vehicle (id, kind, name, version) values (3, 'car', 'shuttle', 1)")
        .await;
    store_literal(&database, "vehicle", "kind", 3, "'bus'").await;
    database
        .query("insert into px.vehicle (id, kind, name, version, doors) values (4, 'car', 'sedan', 1, 4)")
        .await;
    database
}

/// Each root's id, or the issues of the invalid root in its place.
fn checked_ids<R: std::ops::Deref<Target = Vehicle>>(
    roots: impl IntoIterator<Item = Result<R, InvalidRoot>>,
) -> Vec<Result<i64, Vec<(&'static str, String)>>> {
    roots
        .into_iter()
        .map(|root| {
            root.map(|vehicle| vehicle.id).map_err(|invalid| {
                invalid
                    .issues()
                    .iter()
                    .map(|issue| (issue.code(), issue.entity().to_string()))
                    .collect()
            })
        })
        .collect()
}

fn unknown_tag() -> Vec<(&'static str, String)> {
    vec![("stored-data-family-tag-unknown", "Vehicle".to_owned())]
}

#[tokio::test(flavor = "multi_thread")]
async fn a_checked_find_puts_each_root_whose_tag_names_no_concrete_in_its_place() {
    let database = with_a_bus().await;
    let db = scope(&database).await;
    let unchecked = failure(db.find(Vehicle::all().order_by(|v| v.id.asc())).await);
    assert_eq!(
        unchecked,
        (ErrorKind::InvalidData, "stored-data-family-tag-unknown")
    );
    let checked = db
        .find(Vehicle::all().order_by(|v| v.id.asc()))
        .checked()
        .await
        .unwrap();
    assert_eq!(
        checked_ids(&checked),
        [Ok(1), Ok(2), Err(unknown_tag()), Ok(4)]
    );
    assert_eq!((checked.len(), checked.is_empty()), (4, false));
    assert_eq!(
        checked.edition(),
        db.find(Car::all()).await.unwrap().edition()
    );
    assert_eq!(checked_ids(checked.first()), [Ok(1)]);
    assert_eq!(checked_ids(checked.get(4)), []);
    let invalid = checked.get(2).unwrap().unwrap_err();
    let issue = &invalid.issues()[0];
    assert_eq!(
        issue.rejected_value(),
        Some(RejectedValue::Scalar(&Value::String("bus".to_owned())))
    );
    let version: Version = "1".parse().unwrap();
    assert_eq!(
        (
            invalid.ordinal(),
            invalid.object_key(),
            invalid.version(),
            invalid.milestone_pin()
        ),
        (2, None, Some(version), None),
        "a tag naming no concrete leaves the root no key, and its version stands"
    );
    let refusal = parallax::Error::from(invalid.clone());
    assert_eq!(
        (refusal.kind(), refusal.code()),
        (ErrorKind::InvalidData, "stored-data-family-tag-unknown")
    );
    let recovered = refusal.as_invalid_root().unwrap();
    assert_eq!(
        (recovered.ordinal(), recovered.version(), recovered.issues()),
        (2, Some(version), invalid.issues())
    );
    for printed in [
        format!("{invalid}"),
        format!("{invalid:?}"),
        format!("{checked:?}"),
        format!("{refusal}"),
        format!("{refusal:?}"),
    ] {
        assert!(!printed.contains("bus"), "{printed}");
    }
    let mut roots = checked.clone().iter();
    assert_eq!(roots.len(), 4);
    roots.next();
    assert_eq!(format!("{roots:?}"), "CheckedIter { remaining: 3, .. }");
    assert_eq!(
        checked_ids(roots.clone().skip(1)),
        [Err(unknown_tag()), Ok(4)]
    );
    let VehicleVariant::Car(sedan) = checked.get(3).unwrap().unwrap().variant() else {
        panic!("the last root is a car");
    };
    assert_eq!(sedan.doors, Some(4));
    let rows = db.find(Wire::query("Vehicle")).checked().await.unwrap();
    assert_eq!(
        rows.iter()
            .map(|root| root.map(|row| row.to_wire().get("_type").cloned()).is_ok())
            .collect::<Vec<_>>(),
        [true, true, false, true]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_checked_page_counts_an_invalid_root_among_its_roots_and_its_offset() {
    let database = with_a_bus().await;
    let db = scope(&database).await;
    let first = db.page(Vehicle::all(), 3).checked().await.unwrap();
    assert_eq!(
        (
            checked_ids(&first),
            first.has_next(),
            first.len(),
            first.is_empty()
        ),
        (vec![Ok(1), Ok(2), Err(unknown_tag())], true, 3, false)
    );
    assert_eq!(checked_ids(first.clone().first()), [Ok(1)]);
    assert_eq!(checked_ids(first.get(2)), [Err(unknown_tag())]);
    assert_eq!(
        first.edition(),
        db.find(Car::all()).await.unwrap().edition()
    );
    assert!(format!("{first:?}").starts_with("CheckedSnapshotPage { roots: CheckedSnapshot {"));
    let rest = db
        .page(Vehicle::all(), 3)
        .offset(3)
        .checked()
        .await
        .unwrap();
    assert_eq!(
        (checked_ids(rest.iter()), rest.has_next()),
        (vec![Ok(4)], false)
    );
    let offset = db
        .page(Vehicle::all(), 2)
        .offset(2)
        .checked()
        .await
        .unwrap();
    assert_eq!(checked_ids(&offset), [Err(unknown_tag()), Ok(4)]);
    let invalid = offset.first().unwrap().unwrap_err();
    assert_eq!(
        invalid.ordinal(),
        0,
        "a page counts its roots from its own first, whatever its offset"
    );
    assert_eq!(
        failure(db.page(Vehicle::all(), 3).await),
        (ErrorKind::InvalidData, "stored-data-family-tag-unknown")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stream_ends_at_a_root_whose_tag_names_no_concrete_and_a_checked_one_carries_on() {
    use futures_util::StreamExt;
    use futures_util::stream::FusedStream;

    let database = with_a_bus().await;
    let db = scope(&database).await;
    let mut unchecked = db.stream(Vehicle::all()).page_size(2);
    let (delivered, refusal) = drained(&mut unchecked).await;
    let refusal = refusal.expect("the stream ends with its refusal");
    let delivered: Vec<i64> = delivered.iter().map(|vehicle| vehicle.id).collect();
    assert_eq!(
        (delivered, refusal.kind(), refusal.code()),
        (
            vec![1, 2],
            ErrorKind::InvalidData,
            "stored-data-family-tag-unknown"
        )
    );
    assert_eq!(
        refusal.as_invalid_root().map(InvalidRoot::ordinal),
        Some(2),
        "the second page's first root is the stream's third"
    );
    assert!(unchecked.is_terminated());
    let polled: Vec<_> = db.stream(Vehicle::all()).page_size(2).collect().await;
    assert_eq!(
        polled
            .iter()
            .map(|root| root
                .as_ref()
                .map(|vehicle| vehicle.id)
                .map_err(parallax::Error::code))
            .collect::<Vec<_>>(),
        [Ok(1), Ok(2), Err("stored-data-family-tag-unknown")]
    );
    let mut checked = db.stream(Vehicle::all()).page_size(2).checked();
    assert_eq!(
        format!("{checked:?}"),
        "CheckedSnapshotStream { page_size: 2, edition: None, state: \"unread\" }"
    );
    let (roots, ended) = drained_checked(&mut checked).await;
    assert!(ended.is_none());
    let ordinals: Vec<u64> = roots
        .iter()
        .filter_map(|root| root.as_ref().err().map(InvalidRoot::ordinal))
        .collect();
    assert_eq!(ordinals, [2]);
    assert_eq!(
        checked_ids(roots),
        [Ok(1), Ok(2), Err(unknown_tag()), Ok(4)]
    );
    assert!(checked.is_terminated());
    let polled: Vec<_> = db
        .stream(Vehicle::all())
        .page_size(3)
        .checked()
        .collect()
        .await;
    assert_eq!(
        checked_ids(polled.into_iter().map(Result::unwrap)),
        [Ok(1), Ok(2), Err(unknown_tag()), Ok(4)]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unknown_tag_and_a_required_null_classify_beside_valid_roots_in_every_delivery() {
    let database = with_a_bus().await;
    store_null(&database, "vehicle", "name", 4).await;
    let db = scope(&database).await;
    let ordered = || Vehicle::all().order_by(|v| v.id.asc());
    let null = || Err(vec![("stored-data-attribute-null", "Car".to_owned())]);
    let expected = vec![Ok(1), Ok(2), Err(unknown_tag()), null()];
    let unknown = (ErrorKind::InvalidData, "stored-data-family-tag-unknown");

    let checked = db.find(ordered()).checked().await.unwrap();
    assert_eq!(checked_ids(&checked), expected);
    let invalid = checked.get(3).unwrap().unwrap_err();
    let issue = &invalid.issues()[0];
    assert_eq!(
        (issue.field(), issue.key()),
        (Some("name"), Some(&[Value::Int64(4)][..]))
    );
    assert_eq!(failure(db.find(ordered()).await), unknown);
    let wire: WireQuery = serde_json::from_value(serde_json::json!({
        "target": "Vehicle",
        "predicate": { "true": {} },
        "orderBy": [{ "attr": "Vehicle.id" }],
    }))
    .unwrap();
    let wire = db.find(wire).checked().await.unwrap();
    let wire: Vec<_> = wire
        .iter()
        .map(|root| {
            root.map(|node| node.to_wire().get("id").cloned())
                .map_err(|invalid| invalid.issues()[0].code())
        })
        .collect();
    assert_eq!(
        wire,
        [
            Ok(Some(Value::Int64(1))),
            Ok(Some(Value::Int64(2))),
            Err("stored-data-family-tag-unknown"),
            Err("stored-data-attribute-null"),
        ]
    );

    let page = db.page(ordered(), 4).checked().await.unwrap();
    assert_eq!(
        (checked_ids(page.iter()), page.has_next()),
        (expected.clone(), false)
    );
    assert_eq!(failure(db.page(ordered(), 4).await), unknown);

    let (roots, ended) = drained(&mut db.stream(ordered()).page_size(9)).await;
    let delivered: Vec<i64> = roots.iter().map(|vehicle| vehicle.id).collect();
    assert_eq!(
        (delivered, ended.map(|error| (error.kind(), error.code()))),
        (vec![1, 2], Some(unknown))
    );
    let (roots, ended) = drained_checked(&mut db.stream(ordered()).page_size(9).checked()).await;
    assert_eq!((checked_ids(roots), ended.is_none()), (expected, true));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_position_no_concrete_is_composed_below_reads_empty_without_a_statement() {
    let database = database().await;
    let db = scope(&database).await;
    database.query("drop table px.vehicle").await;
    assert!(db.find(Service::all()).await.unwrap().is_empty());
    assert!(db.find(Service::all()).checked().await.unwrap().is_empty());
    assert!(db.find(Wire::query("Service")).await.unwrap().is_empty());
    let page = db.page(Service::all(), 2).offset(1).await.unwrap();
    assert_eq!((page.len(), page.has_next()), (0, false));
    assert!(
        db.stream(Service::all())
            .try_next()
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        failure(db.find(Service::all()).one().await),
        (ErrorKind::NoResult, "no-result-found")
    );
    assert_eq!(
        failure(db.find(Vehicle::all()).await),
        (ErrorKind::Database, "database-statement-failed"),
        "a read of a composed position reaches the dropped table"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_write_through_an_abstract_node_or_its_variant_addresses_the_concrete_row() {
    let database = database().await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        let coupe = tx.find(Vehicle::filter(|v| v.id.eq(1))).one().await?;
        tx.amend(coupe.edit(|v| v.name.set("roadster".to_owned())))
            .await?;
        let VehicleVariant::Car(car) = coupe.variant() else {
            return Err(AppError::Declined);
        };
        tx.amend(car.edit(|c| c.doors.set(Some(4)))).await?;
        let hauler = tx.find(Vehicle::filter(|v| v.id.eq(2))).one().await?;
        let VehicleVariant::Truck(truck) = hauler.variant() else {
            return Err(AppError::Declined);
        };
        tx.delete(&truck).await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(vehicles(&database).await, ["1 car roadster 2 4 -"]);
    db.transact(async |tx| {
        let roadster = tx.find(Vehicle::all()).one().await?;
        tx.delete(&roadster).await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(vehicles(&database).await, Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_insertion_reusing_a_deleted_sibling_s_key_follows_its_deletion() {
    let database = database().await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        let truck = tx.find(Truck::all()).one().await?;
        tx.delete(&truck).await?;
        tx.insert(car(2, "hatch", Some(3))).await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(
        common::logged_writes(&database).await,
        [
            "delete from px.vehicle where id = $1 and kind = $2 and version = $3",
            "insert into px.vehicle(id, kind, name, version, doors) values ($1, $2, $3, $4, $5)",
        ]
    );
    assert_eq!(
        vehicles(&database).await,
        ["1 car coupe 1 2 -", "2 car hatch 1 3 -"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stated_target_of_a_sibling_s_row_finds_none_and_leaves_it() {
    let database = database().await;
    let db = scope(&database).await;
    let outcome = db
        .transact(async |tx| {
            tx.amend(Car::if_version(2, version(1)).edit(|c| c.doors.set(Some(5))))
                .await?;
            Ok::<_, AppError>(())
        })
        .await;
    assert_eq!(
        app_failure(outcome),
        (ErrorKind::Precondition, "write-precondition-failed")
    );
    db.transact(async |tx| {
        tx.replace(Car::if_version(1, version(1)).with(car(1, "hatch", None)))
            .await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(
        vehicles(&database).await,
        ["1 car hatch 2 - -", "2 truck hauler 1 - 3"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn writes_of_one_subtype_batch_and_group_under_one_tag() {
    let database = database().await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        tx.insert(car(3, "sedan", Some(4))).await?;
        tx.insert(car(4, "wagon", None)).await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    db.transact(async |tx| {
        for (car, name) in tx
            .find(Car::filter(|c| c.id.ge(3)).order_by(|c| c.id.asc()))
            .await?
            .iter()
            .zip(["estate", "van"])
        {
            tx.amend(car.edit(|c| c.name.set(name.to_owned()))).await?;
        }
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    db.with_concurrency_preference(Concurrency::Locking)
        .transact(async |tx| {
            for car in &tx.find(Car::filter(|c| c.id.ge(3))).await? {
                tx.delete(&car).await?;
            }
            Ok::<_, AppError>(())
        })
        .await
        .unwrap();
    assert_eq!(
        common::logged_writes(&database).await,
        [
            "insert into px.vehicle(id, kind, name, version, doors) select * from \
             unnest(cast($1 as bigint[]), cast($2 as text[]), cast($3 as text[]), \
             cast($4 as int[]), cast($5 as int[]))",
            "update px.vehicle t set name = v.c3, version = v.c4 from unnest(cast($1 as \
             bigint[]), cast($2 as int[]), cast($3 as text[]), cast($4 as int[])) with \
             ordinality v(c1, c2, c3, c4, ord) where t.id = v.c1 and t.kind = $5 and \
             t.version = v.c2 returning v.ord",
            "delete from px.vehicle t using unnest(cast($1 as bigint[])) with ordinality v(c1, ord) \
             where t.id = v.c1 and t.kind = $2 returning v.ord",
        ]
    );
    assert_eq!(
        vehicles(&database).await,
        ["1 car coupe 1 2 -", "2 truck hauler 1 - 3"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn like_writes_of_unversioned_rows_address_their_keys_beside_one_tag() {
    let database = database().await;
    database
        .query("insert into px.pet (id, kind, name) values (1, 'dog', 'rex'), (2, 'dog', 'fido')")
        .await;
    log_writes(&database, "px.pet").await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        for dog in &tx.find(Dog::all()).await? {
            tx.amend(dog.edit(|d| d.name.set("good".to_owned())))
                .await?;
        }
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    db.transact(async |tx| {
        for dog in &tx.find(Dog::all()).await? {
            tx.delete(&dog).await?;
        }
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(
        common::logged_writes(&database).await,
        [
            "update px.pet set name = $1 where id = any(cast($2 as bigint[])) and kind = $3",
            "delete from px.pet where id = any(cast($1 as bigint[])) and kind = $2",
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wire_node_of_a_concrete_subtype_names_it_under_type() {
    let database = database().await;
    let db = scope(&database).await;
    let car_type = Value::String("Car".to_owned());
    let found = db.find(Wire::query("Car")).one().await.unwrap();
    assert_eq!(
        found.to_wire().field("_type"),
        Some(WireField::Scalar(&car_type))
    );
    assert_eq!(found.to_wire().field("kind"), None);
    db.transact(async |tx| {
        let inserted = tx
            .insert(Wire::object("Car").set("id", 5_i64).set("name", "mini"))
            .await?;
        assert_eq!(
            inserted.to_wire().field("_type"),
            Some(WireField::Scalar(&car_type))
        );
        let coupe = tx.find(Wire::query("Car").eq("id", 1_i64)).one().await?;
        tx.replace(coupe.edit(|row| row.set("name", "sport")))
            .await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(
        vehicles(&database).await,
        [
            "1 car sport 2 - -",
            "2 truck hauler 1 - 3",
            "5 car mini 1 - -"
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_family_s_write_protocol_judges_named_fields_before_resolving_them() {
    let database = database().await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        let row = || Wire::object("Car").set("id", 9_i64).set("name", "kit");
        let refused = |code| (ErrorKind::Usage, code);
        assert_eq!(
            failure(tx.insert(Wire::object("Car").set("name", "kit")).await),
            refused("subtype-write-set-based-unsupported")
        );
        assert_eq!(
            failure(
                tx.insert(row().set("kind", "car").set("axles", 2_i32))
                    .await
            ),
            refused("subtype-write-metadata-field")
        );
        assert_eq!(
            failure(tx.insert(row().set("_type", "Car")).await),
            refused("subtype-write-metadata-field")
        );
        assert_eq!(
            failure(tx.insert(row().set("axles", 2_i32)).await),
            refused("subtype-write-sibling-attribute")
        );
        assert_eq!(
            failure(tx.insert(row().set("fleet", 7_i64)).await),
            refused("subtype-write-sibling-attribute")
        );
        assert_eq!(
            failure(
                tx.insert(Wire::object("Vehicle").set("id", 9_i64).set("name", "kit"))
                    .await
            ),
            refused("abstract-write-target")
        );
        assert_eq!(
            failure(tx.insert(row().set("wheels", 4_i32)).await),
            refused("write-name-undeclared")
        );
        assert_eq!(
            failure(tx.insert(row().set("version", 1_i32)).await),
            refused("framework-owned-member-assigned")
        );
        let stated = |entity| Wire::if_version(entity, 1_i64, version(1));
        assert_eq!(
            failure(
                tx.amend(stated("Car").edit(|r| r.set("axles", 2_i32)))
                    .await
            ),
            refused("subtype-write-sibling-attribute")
        );
        assert_eq!(
            failure(
                tx.replace(stated("Car").with(row().set("kind", "car")))
                    .await
            ),
            refused("subtype-write-metadata-field")
        );
        assert_eq!(
            failure(tx.delete(stated("Vehicle")).await),
            refused("abstract-write-target")
        );
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(common::logged_writes(&database).await, Vec::<String>::new());
}

#[derive(ValueObject, Debug, Clone, PartialEq)]
pub struct Office {
    pub city: String,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "account", strategy = table_per_hierarchy, tag(column = "kind"))]
#[parallax(variants(Corporate, Personal))]
pub struct Account {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(tag_value = "personal")]
pub struct Personal {
    #[parallax(parent)]
    pub account: Account,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(tag_value = "corporate")]
pub struct Corporate {
    #[parallax(parent)]
    pub account: Account,
    pub office: Office,
}

#[tokio::test(flavor = "multi_thread")]
async fn a_write_carrying_a_sibling_s_value_object_is_refused_as_a_sibling_field() {
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    let model = TypedModel::builder()
        .entity::<Account>()
        .entity::<Personal>()
        .entity::<Corporate>()
        .build()
        .unwrap();
    let db = Database::connect(adapter(&database), model, binding())
        .await
        .unwrap()
        .using_database_login();
    db.transact(async |tx| {
        assert_eq!(
            failure(
                tx.insert(
                    Wire::object("Personal")
                        .set("id", 1_i64)
                        .set("office", "Oslo")
                )
                .await
            ),
            (ErrorKind::Usage, "subtype-write-sibling-attribute")
        );
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_typed_write_carrying_a_field_spelled_as_family_metadata_is_refused_as_a_wire_one_is() {
    let database = database().await;
    database
        .query("insert into px.pet (id, kind, name, tag) values (1, 'cat', 'tom', null)")
        .await;
    log_writes(&database, "px.pet").await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        let metadata = (ErrorKind::Usage, "subtype-write-metadata-field");
        let cat = Cat {
            pet: Pet {
                id: 2,
                name: "kit".to_owned(),
            },
            tag: Some("indoor".to_owned()),
        };
        assert_eq!(failure(tx.insert(cat).await), metadata);
        assert_eq!(
            failure(
                tx.insert(Wire::object("Cat").set("id", 2_i64).set("tag", "indoor"))
                    .await
            ),
            metadata
        );
        let tom = tx.find(Cat::all()).one().await?;
        let edited = tom.edit(|c| c.tag.set(Some("indoor".to_owned())));
        assert_eq!(failure(edited.check()), metadata);
        assert_eq!(edited.tag, None);
        assert_eq!(failure(tx.amend(edited).await), metadata);
        let row = tx.find(Wire::query("Cat")).one().await?;
        let edited = row.edit(|row| row.set("tag", "indoor"));
        assert_eq!(failure(edited.check()), metadata);
        assert_eq!(failure(tx.amend(edited).await), metadata);
        let car = tx.find(Wire::query("Car")).one().await?;
        let edited = car.edit(|row| row.set("axles", 2_i32));
        let sibling = (ErrorKind::Usage, "subtype-write-sibling-attribute");
        assert_eq!(failure(edited.check()), sibling);
        assert_eq!(failure(tx.amend(edited).await), sibling);
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(common::logged_writes(&database).await, Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_only_family_refuses_a_write_before_judging_its_fields() {
    let database = database().await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        let read_only = (ErrorKind::Usage, "read-only-write-target");
        assert_eq!(
            failure(
                tx.insert(Magazine {
                    publication: Publication {
                        id: 1,
                        title: "Monthly".to_owned(),
                    },
                    issue: Some(1),
                })
                .await
            ),
            read_only
        );
        assert_eq!(
            failure(
                tx.insert(Wire::object("Magazine").set("kind", "magazine"))
                    .await
            ),
            read_only
        );
        assert_eq!(
            failure(
                tx.insert(Wire::object("Publication").set("id", 1_i64))
                    .await
            ),
            read_only
        );
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
}
