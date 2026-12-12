//! Include Paths guarded to some subtypes' roots: a guard creates no view,
//! so guarded and broad paths through one relationship fill one position,
//! and a relationship below it is loaded at each object some path asking
//! for it reached.

mod common;

use parallax::prelude::*;
use parallax::{Database, Node, ScopedDatabase, Snapshot, WireQuery};
use parallax_fixture_db::{PINNED_POSTGRES, TestDatabase, provisioner};
use parallax_postgres::PostgresBinding;
use serde_json::{Value, json};

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "gi_person")]
#[parallax(one_to_many(pets: Animal, join(id = owner_id), order_by(id)))]
#[parallax(many_to_one(home: Home, join(home_id = id)))]
pub struct Person {
    #[parallax(primary_key)]
    pub id: i64,
    pub name: String,
    pub home_id: Option<i64>,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "gi_home")]
pub struct Home {
    #[parallax(primary_key)]
    pub id: i64,
    pub city: String,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "gi_animal", strategy = table_per_hierarchy, tag(column = "kind"))]
#[parallax(variants(Boar, Cat, Dog))]
#[parallax(reverse_of(owner: Person.pets))]
pub struct Animal {
    #[parallax(primary_key)]
    pub id: i64,
    pub owner_id: Option<i64>,
    pub name: String,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(role = abstract_subtype, variants(Cat, Dog))]
pub struct Pet {
    #[parallax(parent)]
    pub animal: Animal,
    pub chipped: Option<bool>,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(tag_value = "dog")]
pub struct Dog {
    #[parallax(parent)]
    pub pet: Pet,
    pub bark: Option<i32>,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(tag_value = "cat")]
pub struct Cat {
    #[parallax(parent)]
    pub pet: Pet,
    pub indoor: Option<bool>,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(tag_value = "boar")]
pub struct Boar {
    #[parallax(parent)]
    pub animal: Animal,
    pub tusk: Option<i32>,
}

fn model() -> TypedModel {
    TypedModel::builder()
        .entity::<Person>()
        .entity::<Home>()
        .entity::<Animal>()
        .entity::<Pet>()
        .entity::<Dog>()
        .entity::<Cat>()
        .entity::<Boar>()
        .build()
        .unwrap()
}

/// Ada of Oslo owns the dog Rex and the cat Tom, and Bob of Rome the dog
/// Fido. Cy of Oslo owns the cat Kit and the boar Sow, and Dan of Rome the
/// boar Hog.
async fn animals() -> (TestDatabase, ScopedDatabase) {
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    let binding = PostgresBinding::default().default_schema("px");
    database
        .create_tables(model().domain_model(), binding.clone())
        .await;
    database
        .query(
            "insert into px.gi_home (id, city) values (1, 'Oslo'), (2, 'Rome'); \
             insert into px.gi_person (id, name, home_id) values \
             (1, 'Ada', 1), (2, 'Bob', 2), (3, 'Cy', 1), (4, 'Dan', 2); \
             insert into px.gi_animal (id, kind, owner_id, name) values \
             (1, 'dog', 1, 'Rex'), (2, 'cat', 1, 'Tom'), (3, 'dog', 2, 'Fido'), \
             (4, 'cat', 3, 'Kit'), (5, 'boar', 4, 'Hog'), (6, 'boar', 3, 'Sow')",
        )
        .await;
    let db = Database::connect(common::adapter(&database), model(), binding)
        .await
        .unwrap()
        .using_database_login();
    (database, db)
}

fn animal(snapshot: &Snapshot<Animal>, name: &str) -> Node<Animal> {
    snapshot.iter().find(|animal| animal.name == name).unwrap()
}

fn owner(animal: &Node<Animal>) -> Node<Person> {
    animal.owner().unwrap().unwrap()
}

/// The names of the pets the owner's Wire value holds; none where the read
/// left the relationship unloaded at the owner.
fn pets(owner: &Node<Person>) -> Option<Vec<String>> {
    let wire = serde_json::to_value(owner.to_wire()).unwrap();
    let pets = wire.get("pets")?.as_array().unwrap();
    Some(
        pets.iter()
            .map(|pet| pet["name"].as_str().unwrap().to_owned())
            .collect(),
    )
}

/// The city the owner's loaded home relationship reaches; none where the
/// read left it unloaded at the owner.
fn home(owner: &Node<Person>) -> Option<String> {
    let home = owner.home().ok()?;
    Some(home.unwrap().city.clone())
}

fn names(names: &[&str]) -> Vec<String> {
    names.iter().map(|&name| name.to_owned()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_guarded_path_beside_a_broad_one_loads_its_continuation_on_each_owner_its_guard_reached()
{
    let (_database, db) = animals().await;
    let homes = db
        .find(
            Animal::all()
                .include(AnimalFields::owner)
                .include_for::<Dog>(|d| d.owner().home()),
        )
        .await
        .unwrap();
    let reached = |name| home(&owner(&animal(&homes, name)));
    assert_eq!(reached("Rex"), Some("Oslo".to_owned()));
    assert_eq!(
        reached("Tom"),
        Some("Oslo".to_owned()),
        "a dog reached Ada too, so the cat's owner is the one Ada whose home is loaded"
    );
    assert_eq!(reached("Fido"), Some("Rome".to_owned()));
    for reached_by_no_dog in ["Kit", "Sow", "Hog"] {
        assert_eq!(
            reached(reached_by_no_dog),
            None,
            "{reached_by_no_dog}'s owner"
        );
    }
    assert_eq!(
        serde_json::to_value(animal(&homes, "Kit").to_wire()).unwrap()["owner"],
        json!({ "id": 3, "name": "Cy", "homeId": 1 }),
        "a relationship no fetch read at an owner is absent from its Wire value"
    );

    let pets_of = db
        .find(
            Animal::all()
                .include(AnimalFields::owner)
                .include_for::<Dog>(|d| d.owner().pets()),
        )
        .await
        .unwrap();
    let reached = |name| pets(&owner(&animal(&pets_of, name)));
    assert_eq!(reached("Rex"), Some(names(&["Rex", "Tom"])));
    assert_eq!(reached("Tom"), Some(names(&["Rex", "Tom"])));
    assert_eq!(reached("Fido"), Some(names(&["Fido"])));
    for reached_by_no_dog in ["Kit", "Sow", "Hog"] {
        assert_eq!(
            reached(reached_by_no_dog),
            None,
            "{reached_by_no_dog}'s owner"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn overlapping_guards_each_load_their_own_continuation_on_one_shared_owner() {
    let (_database, db) = animals().await;
    let snapshot = db
        .find(
            Animal::all()
                .include_for::<Pet>(|p| p.owner().pets())
                .include_for::<Dog>(|d| d.owner().home()),
        )
        .await
        .unwrap();
    let continuations = |name| {
        let owner = owner(&animal(&snapshot, name));
        (pets(&owner), home(&owner))
    };
    let ada = (Some(names(&["Rex", "Tom"])), Some("Oslo".to_owned()));
    assert_eq!(continuations("Rex"), ada);
    assert_eq!(
        continuations("Tom"),
        ada,
        "the dog's path reached Ada's home"
    );
    assert_eq!(
        continuations("Fido"),
        (Some(names(&["Fido"])), Some("Rome".to_owned()))
    );
    assert_eq!(
        continuations("Kit"),
        (Some(names(&["Kit", "Sow"])), None),
        "no dog reached Cy"
    );
    for boar in ["Hog", "Sow"] {
        assert!(animal(&snapshot, boar).owner().is_err(), "{boar}'s owner");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wire_owner_renders_every_continuation_a_path_that_reached_it_asked_for() {
    let (_database, db) = animals().await;
    let query: WireQuery = serde_json::from_value(json!({
        "target": "Animal",
        "predicate": { "true": {} },
        "includes": [
            {
                "appliesTo": ["Cat", "Dog"],
                "segments": [{ "rel": "Animal.owner" }, { "rel": "Person.pets" }],
            },
            {
                "appliesTo": ["Boar", "Dog"],
                "segments": [{ "rel": "Animal.owner" }, { "rel": "Person.home" }],
            },
        ],
    }))
    .unwrap();
    let snapshot = db.find(query).await.unwrap();
    let owners: Vec<(String, Value)> = snapshot
        .iter()
        .map(|animal| {
            let wire = serde_json::to_value(animal.to_wire()).unwrap();
            let owner = &wire["owner"];
            let pets = owner["pets"].as_array().map(|pets| {
                pets.iter()
                    .map(|pet| pet["name"].clone())
                    .collect::<Vec<_>>()
            });
            let reached = json!([owner["name"], pets, owner["home"]["city"]]);
            (wire["name"].as_str().unwrap().to_owned(), reached)
        })
        .collect();
    let owner = |name: &str| &owners.iter().find(|(held, _)| held == name).unwrap().1;
    let ada = json!(["Ada", ["Rex", "Tom"], "Oslo"]);
    assert_eq!(owner("Rex"), &ada);
    assert_eq!(owner("Tom"), &ada);
    assert_eq!(owner("Fido"), &json!(["Bob", ["Fido"], "Rome"]));
    assert_eq!(
        owner("Kit"),
        &json!(["Cy", ["Kit", "Sow"], "Oslo"]),
        "the cat's path reached Cy's pets and the boar's his home"
    );
    assert_eq!(owner("Sow"), owner("Kit"));
    assert_eq!(
        owner("Hog"),
        &json!(["Dan", null, "Rome"]),
        "no cat or dog reached Dan"
    );
}
