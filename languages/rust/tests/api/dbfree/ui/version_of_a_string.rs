use parallax::prelude::*;

#[derive(Entity)]
#[parallax(table = "orders", optimistic_locking(version: String))]
pub struct Order {
    #[parallax(primary_key)]
    pub id: i64,
}

fn main() {}
