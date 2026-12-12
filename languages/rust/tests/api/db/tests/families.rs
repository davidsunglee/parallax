mod common;

use common::{AppError, TestDatabase, adapter, app_failure, binding, failure, log_writes};
use parallax::prelude::*;
use parallax::{
    Concurrency, Database, ErrorKind, ScopedDatabase, Value, Version, Wire, WireMember,
};
use parallax_fixture_db::{PINNED_POSTGRES, provisioner};

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "vehicle", strategy = table_per_hierarchy, tag(column = "kind"))]
#[parallax(optimistic_locking(version: i32))]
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
#[parallax(tag_value = "truck")]
pub struct Truck {
    #[parallax(parent)]
    pub vehicle: Vehicle,
    pub axles: Option<i32>,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(role = abstract_subtype)]
pub struct Commercial {
    #[parallax(parent)]
    pub vehicle: Vehicle,
    pub fleet: Option<i64>,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "pet", strategy = table_per_hierarchy, tag(column = "kind"))]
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
        found.to_wire().member("_type"),
        Some(WireMember::Value(&car_type))
    );
    assert_eq!(found.to_wire().member("kind"), None);
    db.transact(async |tx| {
        let inserted = tx
            .insert(Wire::row("Car").set("id", 5_i64).set("name", "mini"))
            .await?;
        assert_eq!(
            inserted.to_wire().member("_type"),
            Some(WireMember::Value(&car_type))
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
async fn a_family_s_write_protocol_judges_named_members_before_resolving_them() {
    let database = database().await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        let row = || Wire::row("Car").set("id", 9_i64).set("name", "kit");
        let refused = |code| (ErrorKind::Usage, code);
        assert_eq!(
            failure(tx.insert(Wire::row("Car").set("name", "kit")).await),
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
                tx.insert(Wire::row("Vehicle").set("id", 9_i64).set("name", "kit"))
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
async fn a_write_carrying_a_sibling_s_value_object_is_refused_as_a_sibling_member() {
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
                tx.insert(Wire::row("Personal").set("id", 1_i64).set("office", "Oslo"))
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
async fn a_typed_write_carrying_a_member_spelled_as_family_metadata_is_refused_as_a_wire_one_is() {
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
                tx.insert(Wire::row("Cat").set("id", 2_i64).set("tag", "indoor"))
                    .await
            ),
            metadata
        );
        let tom = tx.find(Cat::all()).one().await?;
        assert_eq!(
            failure(
                tx.amend(tom.edit(|c| c.tag.set(Some("indoor".to_owned()))))
                    .await
            ),
            metadata
        );
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(common::logged_writes(&database).await, Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_only_family_refuses_a_write_before_judging_its_members() {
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
                tx.insert(Wire::row("Magazine").set("kind", "magazine"))
                    .await
            ),
            read_only
        );
        assert_eq!(
            failure(tx.insert(Wire::row("Publication").set("id", 1_i64)).await),
            read_only
        );
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
}
