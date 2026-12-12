use parallax::prelude::*;

#[derive(Entity)]
#[parallax(table = "owners")]
#[parallax(one_to_many(animals: Animal, join(id = owner_id)))]
pub struct Owner {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "animals", strategy = table_per_hierarchy, tag(column = "kind"))]
#[parallax(variants(Dog))]
pub struct Animal {
    #[parallax(primary_key)]
    pub id: i64,
    pub owner_id: i64,
}

#[derive(Entity)]
#[parallax(tag_value = "dog")]
pub struct Dog {
    #[parallax(parent)]
    pub animal: Animal,
    pub bark: i32,
}

fn queries() {
    let _ = Animal::filter(|a| a.is_a::<Owner>());
    let _ = Dog::filter(|d| d.is_a::<Animal>());
    let _ = Animal::all().include_for::<Owner>(|o| o.animals());
    let _ = Owner::all().include(|o| o.animals().narrow::<Owner>());
}

fn main() {}
