use parallax::prelude::*;

#[derive(Entity)]
#[parallax(table = "boxes")]
pub struct Boxed<T> {
    #[parallax(primary_key)]
    pub id: i64,
    pub content: T,
}

#[derive(Entity)]
#[parallax(table = "devices")]
pub struct Device<const SLOT: u32 = 0> {
    #[parallax(primary_key)]
    pub id: i64,
}

fn main() {}
