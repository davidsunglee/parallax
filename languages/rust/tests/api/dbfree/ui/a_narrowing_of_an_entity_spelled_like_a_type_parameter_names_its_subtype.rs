use parallax::prelude::*;

#[derive(Entity)]
#[parallax(table = "owners")]
pub struct Owner {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "ts", strategy = table_per_hierarchy, tag(column = "kind"))]
#[parallax(variants(U))]
pub struct T {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(tag_value = "u")]
pub struct U {
    #[parallax(parent)]
    pub t: T,
}

fn queries() {
    let _ = T::filter(|t| t.is_a::<Owner>());
    let _ = T::filter(|t| t.is_a_where::<Owner>(|o| o.id.eq(1)));
}

fn main() {}
