use parallax::prelude::*;

#[derive(Entity)]
#[parallax(tabel = "orders")]
pub struct Order {
    #[parallax(primary_key)]
    pub id: i64,
}

fn main() {}
