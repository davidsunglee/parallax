use parallax::prelude::*;
use parallax::{BuildError, Numeric};

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility", table = "animal")]
#[parallax(strategy = table_per_hierarchy, tag(column = "kind"))]
#[parallax(variants(Dog, Cat, WildBoar))]
#[parallax(reverse_of(owner: Person.animals))]
pub struct Animal {
    #[parallax(primary_key)]
    pub id: i64,
    #[parallax(max_length = 32)]
    pub name: String,
    pub owner_id: Option<i64>,
}

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility")]
#[parallax(role = abstract_subtype, variants(Dog, Cat))]
pub struct Pet {
    #[parallax(parent)]
    pub animal: Animal,
    #[parallax(max_length = 16)]
    pub license_id: Option<String>,
}

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility", tag_value = "dog")]
pub struct Dog {
    #[parallax(parent)]
    pub pet: Pet,
    pub bark_volume: Option<i32>,
}

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility", tag_value = "cat")]
pub struct Cat {
    #[parallax(parent)]
    pub pet: Pet,
    pub indoor: Option<bool>,
}

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility", tag_value = "boar")]
pub struct WildBoar {
    #[parallax(parent)]
    pub animal: Animal,
    #[parallax(numeric(18, 2))]
    pub tusk_length: Option<Numeric>,
}

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility", table = "person")]
#[parallax(one_to_many(animals: Animal, join(id = owner_id)))]
#[parallax(one_to_many(pets: Pet, join(id = owner_id)))]
pub struct Person {
    #[parallax(primary_key)]
    pub id: i64,
    #[parallax(max_length = 32)]
    pub name: String,
}

pub fn model() -> Result<TypedModel, BuildError> {
    TypedModel::builder()
        .entity::<Animal>()
        .entity::<Pet>()
        .entity::<Dog>()
        .entity::<Cat>()
        .entity::<WildBoar>()
        .entity::<Person>()
        .build()
}
