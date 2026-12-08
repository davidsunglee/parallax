use parallax::prelude::*;

#[derive(Entity)]
#[parallax(table = "boxes")]
pub struct Boxed<T> {
    #[parallax(primary_key)]
    pub id: i64,
    pub content: T,
}

fn main() {}
