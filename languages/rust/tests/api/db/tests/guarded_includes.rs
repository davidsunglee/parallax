//! Include Paths guarded to some subtypes' roots: a guard creates no view,
//! so guarded and broad paths through one relationship fill one position,
//! and a relationship below it is loaded at each node a path asking for it
//! reached, never because another root's path reached the same object.

mod common;

use parallax::prelude::*;
use parallax::{Database, Node, ScopedDatabase, Snapshot, Wire, WireQuery};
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

/// Ada of Oslo owns the dogs Rex and Max and the cat Tom, and Bob of Rome
/// the dog Fido. Cy of Oslo owns the cat Kit and the boar Sow, and Dan of
/// Rome the boar Hog. Eve has no home and no animal.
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
             (1, 'Ada', 1), (2, 'Bob', 2), (3, 'Cy', 1), (4, 'Dan', 2), (5, 'Eve', null); \
             insert into px.gi_animal (id, kind, owner_id, name) values \
             (1, 'dog', 1, 'Rex'), (2, 'cat', 1, 'Tom'), (3, 'dog', 2, 'Fido'), \
             (4, 'cat', 3, 'Kit'), (5, 'boar', 4, 'Hog'), (6, 'boar', 3, 'Sow'), \
             (7, 'dog', 1, 'Max')",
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

/// The names of the pets the owner's typed accessor reaches; none where the
/// read left the relationship unloaded at the owner.
fn pets(owner: &Node<Person>) -> Option<Vec<String>> {
    let pets = owner.pets().ok()?;
    Some(pets.iter().map(|pet| pet.name.clone()).collect())
}

/// The names of the pets the owner's Wire value holds; none where the read
/// left the relationship unloaded at the owner.
fn wire_pets(owner: &Node<Person>) -> Option<Vec<String>> {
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

fn wire_name(node: &Node<Wire>) -> String {
    let wire = serde_json::to_value(node.to_wire()).unwrap();
    wire["name"].as_str().unwrap().to_owned()
}

fn names(names: &[&str]) -> Vec<String> {
    names.iter().map(|&name| name.to_owned()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_guarded_continuation_is_loaded_on_the_owners_its_guard_reached_and_on_no_other_path() {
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
        reached("Max"),
        Some("Oslo".to_owned()),
        "two dogs sharing an owner"
    );
    assert_eq!(reached("Fido"), Some("Rome".to_owned()));
    assert_eq!(
        reached("Tom"),
        None,
        "a cat reaches the Ada the dogs reach, but its own path asked for no home"
    );
    for reached_by_no_dog in ["Kit", "Sow", "Hog"] {
        assert_eq!(
            reached(reached_by_no_dog),
            None,
            "{reached_by_no_dog}'s owner"
        );
    }
    for reached_by_a_cat_or_boar in ["Tom", "Kit"] {
        assert_eq!(
            serde_json::to_value(animal(&homes, reached_by_a_cat_or_boar).to_wire()).unwrap()
                ["owner"]
                .get("home"),
            None,
            "a relationship no fetch read along {reached_by_a_cat_or_boar}'s path is absent \
             from its owner's Wire value"
        );
    }

    let pets_of = db
        .find(
            Animal::all()
                .include(AnimalFields::owner)
                .include_for::<Dog>(|d| d.owner().pets()),
        )
        .await
        .unwrap();
    let ada = names(&["Rex", "Tom", "Max"]);
    let reached = |name| pets(&owner(&animal(&pets_of, name)));
    assert_eq!(reached("Rex"), Some(ada.clone()));
    assert_eq!(reached("Max"), Some(ada.clone()));
    assert_eq!(reached("Fido"), Some(names(&["Fido"])));
    assert!(
        owner(&animal(&pets_of, "Tom")).pets().is_err(),
        "the same Ada row, reached through a cat"
    );
    assert_eq!(wire_pets(&owner(&animal(&pets_of, "Rex"))), Some(ada));
    assert_eq!(wire_pets(&owner(&animal(&pets_of, "Tom"))), None);
    for reached_by_no_dog in ["Kit", "Sow", "Hog"] {
        assert_eq!(
            reached(reached_by_no_dog),
            None,
            "{reached_by_no_dog}'s owner"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_broad_path_loads_its_continuation_on_every_owner_beside_a_guarded_one() {
    let (_database, db) = animals().await;
    let snapshot = db
        .find(
            Animal::all()
                .include(|a| a.owner().pets())
                .include_for::<Dog>(|d| d.owner().pets()),
        )
        .await
        .unwrap();
    let reached = |name| pets(&owner(&animal(&snapshot, name)));
    let ada = Some(names(&["Rex", "Tom", "Max"]));
    for name in ["Rex", "Max", "Tom"] {
        assert_eq!(reached(name), ada, "{name}'s owner");
    }
    assert_eq!(reached("Fido"), Some(names(&["Fido"])));
    assert_eq!(reached("Kit"), Some(names(&["Kit", "Sow"])));
    assert_eq!(reached("Sow"), Some(names(&["Kit", "Sow"])));
    assert_eq!(reached("Hog"), Some(names(&["Hog"])));
}

#[tokio::test(flavor = "multi_thread")]
async fn overlapping_guards_each_load_their_own_continuation_along_their_own_paths() {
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
    let ada = Some(names(&["Rex", "Tom", "Max"]));
    assert_eq!(continuations("Rex"), (ada.clone(), Some("Oslo".to_owned())));
    assert_eq!(continuations("Max"), (ada.clone(), Some("Oslo".to_owned())));
    assert_eq!(
        continuations("Tom"),
        (ada, None),
        "a pet's path reached Ada's pets, and only a dog's her home"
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
async fn a_wire_owner_renders_the_continuations_its_own_path_asked_for() {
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
    let ada = json!(["Ada", ["Rex", "Tom", "Max"], "Oslo"]);
    assert_eq!(owner("Rex"), &ada);
    assert_eq!(owner("Max"), &ada);
    assert_eq!(
        owner("Tom"),
        &json!(["Ada", ["Rex", "Tom", "Max"], null]),
        "the cat's path asked for Ada's pets, and only a boar's or a dog's for her home"
    );
    assert_eq!(owner("Fido"), &json!(["Bob", ["Fido"], "Rome"]));
    assert_eq!(owner("Kit"), &json!(["Cy", ["Kit", "Sow"], null]));
    assert_eq!(owner("Sow"), &json!(["Cy", null, "Oslo"]));
    assert_eq!(
        owner("Hog"),
        &json!(["Dan", null, "Rome"]),
        "no cat or dog reached Dan"
    );

    let wire_owner = |name: &str| {
        let animal = snapshot.iter().find(|animal| wire_name(animal) == name);
        animal.unwrap().one("owner").unwrap().unwrap()
    };
    let pets: Vec<String> = wire_owner("Rex")
        .many("pets")
        .unwrap()
        .iter()
        .map(|pet| wire_name(&pet))
        .collect();
    assert_eq!(pets, names(&["Rex", "Tom", "Max"]));
    assert!(wire_owner("Sow").many("pets").is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_abstract_target_reads_through_typed_and_wire_accessors_even_when_loaded_empty() {
    let (_database, db) = animals().await;
    let people = db
        .find(Person::all().include(PersonFields::pets))
        .await
        .unwrap();
    let person = |name: &str| people.iter().find(|person| person.name == name).unwrap();
    assert_eq!(pets(&person("Ada")), Some(names(&["Rex", "Tom", "Max"])));
    assert_eq!(pets(&person("Eve")), Some(Vec::new()));

    let eve = db
        .find(Person::filter(|p| p.name.eq("Eve")).include(PersonFields::pets))
        .await
        .unwrap();
    assert_eq!(
        pets(&eve.first().unwrap()),
        Some(Vec::new()),
        "a relationship loaded where no row of any concrete it holds was read"
    );

    let query = |predicate: Value| -> WireQuery {
        serde_json::from_value(json!({
            "target": "Person",
            "predicate": predicate,
            "includes": [{ "segments": [{ "rel": "Person.pets" }] }],
        }))
        .unwrap()
    };
    let people = db.find(query(json!({ "true": {} }))).await.unwrap();
    let wire_pets = |name: &str| -> Vec<String> {
        let person = people.iter().find(|person| wire_name(person) == name);
        person
            .unwrap()
            .many("pets")
            .unwrap()
            .iter()
            .map(|pet| wire_name(&pet))
            .collect()
    };
    assert_eq!(wire_pets("Ada"), names(&["Rex", "Tom", "Max"]));
    assert_eq!(wire_pets("Eve"), Vec::<String>::new());
    let eve = db
        .find(query(
            json!({ "eq": { "path": "Person.name", "value": "Eve" } }),
        ))
        .await
        .unwrap();
    assert!(eve.first().unwrap().many("pets").unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_narrowed_view_reads_as_its_subtype_beside_a_broad_view_holding_other_concretes() {
    let (_database, db) = animals().await;
    let people = db
        .find(
            Person::all()
                .include(PersonFields::pets)
                .include(|p| p.pets().narrow::<Pet>()),
        )
        .await
        .unwrap();
    let narrowed = |name: &str| -> Vec<String> {
        let person = people.iter().find(|person| person.name == name).unwrap();
        let pets = person.view(|p| p.pets().narrow::<Pet>()).unwrap();
        pets.iter().map(|pet| pet.animal.name.clone()).collect()
    };
    assert_eq!(narrowed("Ada"), names(&["Rex", "Tom", "Max"]));
    assert_eq!(narrowed("Cy"), names(&["Kit"]), "the broad view's boar Sow");
    assert_eq!(narrowed("Dan"), Vec::<String>::new(), "a boar alone");
    assert_eq!(narrowed("Eve"), Vec::<String>::new());
}
