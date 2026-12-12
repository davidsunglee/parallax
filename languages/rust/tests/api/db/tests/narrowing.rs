//! Narrowing in Typed code: a subtype test in a filter, a navigation
//! narrowed to a subtype in a predicate and an include, the view such an
//! include fills, and an include followed from some subtypes' roots alone.

mod common;

use parallax::prelude::*;
use parallax::{Database, ErrorKind, Node, ScopedDatabase, Snapshot};
use parallax_fixture_db::{PINNED_POSTGRES, TestDatabase, provisioner};
use parallax_postgres::PostgresBinding;

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "nar_owner")]
#[parallax(one_to_many(animals: Animal, join(id = owner_id), order_by(id)))]
#[parallax(many_to_one(favorite: Animal, join(favorite_id = id)))]
pub struct Owner {
    #[parallax(primary_key)]
    pub id: i64,
    pub name: String,
    pub favorite_id: Option<i64>,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "nar_animal", strategy = table_per_hierarchy, tag(column = "kind"))]
#[parallax(variants(Cat, Dog))]
#[parallax(reverse_of(owner: Owner.animals))]
pub struct Animal {
    #[parallax(primary_key)]
    pub id: i64,
    pub owner_id: Option<i64>,
    pub name: String,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(tag_value = "dog")]
#[parallax(many_to_one(trainer: Trainer, join(trainer_id = id)))]
pub struct Dog {
    #[parallax(parent)]
    pub animal: Animal,
    pub trainer_id: Option<i64>,
    pub bark: Option<i32>,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(tag_value = "cat")]
pub struct Cat {
    #[parallax(parent)]
    pub animal: Animal,
    pub indoor: Option<bool>,
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "nar_trainer")]
pub struct Trainer {
    #[parallax(primary_key)]
    pub id: i64,
    pub name: String,
}

fn model() -> TypedModel {
    TypedModel::builder()
        .entity::<Owner>()
        .entity::<Animal>()
        .entity::<Dog>()
        .entity::<Cat>()
        .entity::<Trainer>()
        .build()
        .unwrap()
}

/// Ada owns the dog Rex, whom Tess trains, and the indoor cat Tom, her
/// favourite. Bob owns the untrained dog Fido and favours Rex.
async fn animals() -> (TestDatabase, ScopedDatabase) {
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    let binding = PostgresBinding::default().default_schema("px");
    database
        .create_tables(model().domain_model(), binding.clone())
        .await;
    database
        .query(
            "insert into px.nar_trainer (id, name) values (7, 'Tess'); \
             insert into px.nar_owner (id, name, favorite_id) values \
             (1, 'Ada', 2), (2, 'Bob', 1); \
             insert into px.nar_animal (id, kind, owner_id, name, trainer_id, bark, indoor) \
             values (1, 'dog', 1, 'Rex', 7, 5, null), (2, 'cat', 1, 'Tom', null, null, true), \
             (3, 'dog', 2, 'Fido', null, 2, null)",
        )
        .await;
    let db = Database::connect(common::adapter(&database), model(), binding)
        .await
        .unwrap()
        .using_database_login();
    (database, db)
}

fn owners(snapshot: &Snapshot<Owner>) -> Vec<String> {
    let mut names: Vec<String> = snapshot.iter().map(|owner| owner.name.clone()).collect();
    names.sort_unstable();
    names
}

fn animal_ids(snapshot: &Snapshot<Animal>) -> Vec<i64> {
    let mut ids: Vec<i64> = snapshot.iter().map(|animal| animal.id).collect();
    ids.sort_unstable();
    ids
}

fn name<T: Entity + std::ops::Deref<Target = Animal>>(node: &Node<T>) -> String {
    node.name.clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subtype_test_filters_the_rows_and_its_condition_reads_the_subtype() {
    let (_database, db) = animals().await;
    let dogs = db
        .find(Animal::filter(AnimalFields::is_a::<Dog>))
        .await
        .unwrap();
    assert_eq!(animal_ids(&dogs), [1, 3]);
    let either = db
        .find(Animal::filter(|a| {
            a.is_a_where::<Dog>(|d| d.bark.gt(3))
                .or(a.is_a_where::<Cat>(|c| c.indoor.eq(true)))
        }))
        .await
        .unwrap();
    assert_eq!(animal_ids(&either), [1, 2]);
    let not_dogs = db
        .find(Animal::filter(|a| a.is_a::<Dog>().not()))
        .await
        .unwrap();
    assert_eq!(animal_ids(&not_dogs), [2]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_to_one_target_is_tested_and_read_as_the_subtype_it_narrows_to() {
    let (_database, db) = animals().await;
    let favours_a_dog = db
        .find(Owner::filter(|o| o.favorite().is_a::<Dog>()))
        .await
        .unwrap();
    assert_eq!(owners(&favours_a_dog), ["Bob"]);
    let favours_an_indoor_cat = db
        .find(Owner::filter(|o| {
            o.favorite().narrow::<Cat>().indoor.eq(true)
        }))
        .await
        .unwrap();
    assert_eq!(owners(&favours_an_indoor_cat), ["Ada"]);
    let favours_no_loud_dog = db
        .find(Owner::filter(|o| {
            o.favorite().is_a_where::<Dog>(|d| d.bark.gt(3)).not()
        }))
        .await
        .unwrap();
    assert_eq!(
        owners(&favours_no_loud_dog),
        ["Ada"],
        "a favourite that is no dog fails the test, so its negation holds"
    );
    let kept_by_a_loud_dog_s_fan = db
        .find(Animal::filter(|a| {
            a.owner().favorite().narrow::<Dog>().bark.gt(3)
        }))
        .await
        .unwrap();
    assert_eq!(
        animal_ids(&kept_by_a_loud_dog_s_fan),
        [3],
        "a narrowing past another relationship reads the target that relationship reaches"
    );
    let favours_a_dog_again = db
        .find(Owner::filter(|o| {
            o.favorite().narrow::<Dog>().is_a::<Dog>()
        }))
        .await
        .unwrap();
    assert_eq!(owners(&favours_a_dog_again), ["Bob"]);
    let error = db
        .find(Owner::filter(|o| {
            o.favorite().narrow::<Dog>().animal.is_a::<Cat>()
        }))
        .await
        .unwrap_err();
    assert_eq!(
        (error.kind(), error.code()),
        (ErrorKind::Usage, "narrow-outside-relationship-target"),
        "a test through the ancestor's tokens stays inside the narrowing it reaches past"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_narrowed_to_many_navigation_quantifies_over_the_subtype_s_entities_alone() {
    let (_database, db) = animals().await;
    let find = async |predicate: fn(&OwnerFields) -> parallax::Predicate<Owner>| {
        owners(&db.find(Owner::filter(predicate)).await.unwrap())
    };
    assert_eq!(
        find(|o| o.animals().narrow::<Dog>().any(|d| d.bark.gt(3))).await,
        ["Ada"]
    );
    assert_eq!(
        find(|o| o.animals().narrow::<Dog>().all(|d| d.bark.gt(3))).await,
        ["Ada"],
        "a cat is no counterexample to what every dog satisfies"
    );
    assert_eq!(
        find(|o| o.animals().narrow::<Cat>().all(|c| c.indoor.eq(true))).await,
        ["Ada", "Bob"],
        "an owner of no cat satisfies what every cat satisfies"
    );
    assert_eq!(
        find(|o| o.animals().narrow::<Cat>().is_empty()).await,
        ["Bob"]
    );
    assert_eq!(
        find(|o| o.animals().narrow::<Cat>().not_empty()).await,
        ["Ada"]
    );
    assert_eq!(
        find(|o| o.animals().narrow::<Dog>().any(|d| d.trainer().exists())).await,
        ["Ada"],
        "a relationship only the subtype declares is read in the narrowed scope"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_narrowed_include_fills_a_view_of_its_own_and_leaves_the_broad_relationship_unloaded() {
    let (_database, db) = animals().await;
    let snapshot = db
        .find(
            Owner::all()
                .include(|o| o.animals().narrow::<Dog>().trainer())
                .include(|o| o.favorite().narrow::<Dog>()),
        )
        .await
        .unwrap();
    let owner = |wanted: &str| -> Node<Owner> {
        snapshot.iter().find(|owner| owner.name == wanted).unwrap()
    };
    let (ada, bob) = (owner("Ada"), owner("Bob"));
    let dogs = ada.view(|o| o.animals().narrow::<Dog>()).unwrap();
    assert_eq!(
        dogs.iter().map(|dog| name(&dog)).collect::<Vec<_>>(),
        ["Rex"]
    );
    let rex = dogs.iter().next().unwrap();
    assert_eq!(rex.trainer().unwrap().unwrap().name, "Tess");
    assert!(ada.animals().is_err(), "the broad view was not read");
    assert!(ada.view(OwnerPaths::animals).is_err());
    assert!(ada.view(|o| o.animals().narrow::<Cat>()).is_err());
    assert!(ada.view(|o| o.favorite().narrow::<Cat>()).is_err());
    assert!(
        rex.view(|d| d.owner().animals()).is_err(),
        "a view is of one relationship"
    );
    assert!(
        ada.view(|o| o.favorite().narrow::<Dog>())
            .unwrap()
            .is_none(),
        "a favourite that is no dog is absent from the view"
    );
    let favourite = bob.view(|o| o.favorite().narrow::<Dog>()).unwrap();
    assert_eq!(favourite.as_ref().map(name).as_deref(), Some("Rex"));
    assert!(bob.favorite().is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_guarded_include_is_followed_from_the_subtype_s_roots_alone() {
    let (_database, db) = animals().await;
    let snapshot = db
        .find(
            Animal::all()
                .include_for::<Dog>(|d| d.owner())
                .include_for::<Dog>(DogFields::trainer),
        )
        .await
        .unwrap();
    for animal in &snapshot {
        match animal.variant() {
            AnimalVariant::Dog(dog) => {
                assert!(animal.owner().unwrap().is_some());
                let trainer = dog.trainer().unwrap();
                assert_eq!(
                    trainer.map(|trainer| trainer.name.clone()),
                    (dog.id == 1).then(|| "Tess".to_owned())
                );
            }
            AnimalVariant::Cat(_) => {
                assert!(animal.owner().is_err(), "a cat's owner was not included");
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_broad_include_reaching_an_unknown_tag_invalidates_each_root_reaching_it() {
    let (database, db) = animals().await;
    database
        .query(
            "insert into px.nar_animal (id, kind, owner_id, name) values \
             (4, 'bird', 2, 'Tweety'), (5, 'bird', 2, 'Polly')",
        )
        .await;
    let broad = || {
        Owner::all()
            .order_by(|o| o.id.asc())
            .include(OwnerFields::animals)
    };
    assert_eq!(
        common::failure(db.find(broad()).await),
        (ErrorKind::InvalidData, "stored-data-family-tag-unknown")
    );
    let checked = db.find(broad()).checked().await.unwrap();
    let roots: Vec<Result<String, Vec<&str>>> = checked
        .iter()
        .map(|root| {
            root.map(|owner| owner.name.clone()).map_err(|invalid| {
                invalid
                    .issues()
                    .iter()
                    .map(parallax::StoredDataIssue::code)
                    .collect()
            })
        })
        .collect();
    assert_eq!(
        roots,
        [
            Ok("Ada".to_owned()),
            Err(vec![
                "stored-data-family-tag-unknown",
                "stored-data-family-tag-unknown"
            ])
        ]
    );
    let dogs = db
        .find(Owner::all().include(|o| o.animals().narrow::<Dog>()))
        .await
        .unwrap();
    assert_eq!(
        dogs.len(),
        2,
        "a narrowed view never reads the row of a tag it does not select"
    );
}
