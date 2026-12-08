use parallax::prelude::*;

#[derive(Entity)]
#[parallax(table = "orders")]
pub struct Order {
    #[parallax(primary_key)]
    pub id: i64,
    #[parallax(key_sequence("order_no"))]
    pub number: i64,
}

fn main() {}
