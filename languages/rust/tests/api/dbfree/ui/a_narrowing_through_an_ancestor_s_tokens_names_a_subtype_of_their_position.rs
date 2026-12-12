use parallax::prelude::*;

#[derive(Entity)]
#[parallax(table = "owners")]
#[parallax(many_to_one(favorite: Animal, join(favorite_id = id)))]
pub struct Owner {
    #[parallax(primary_key)]
    pub id: i64,
    pub favorite_id: i64,
}

#[derive(Entity)]
#[parallax(table = "animals", strategy = table_per_hierarchy, tag(column = "kind"))]
#[parallax(variants(Dog, Cat))]
pub struct Animal {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(tag_value = "dog")]
pub struct Dog {
    #[parallax(parent)]
    pub animal: Animal,
    pub bark: i32,
}

#[derive(Entity)]
#[parallax(tag_value = "cat")]
pub struct Cat {
    #[parallax(parent)]
    pub animal: Animal,
    pub indoor: bool,
}

fn queries() {
    let _ = Dog::filter(|d| d.animal.is_a::<Cat>());
    let _ = Dog::filter(|d| AnimalFields::is_a::<Cat>(d));
    let _ = Dog::filter(|d| d.animal.is_a_where::<Cat>(|c| c.indoor.eq(true)));
    let _ = Owner::filter(|o| o.favorite().narrow::<Dog>().animal.is_a::<Cat>());
}

fn main() {}
