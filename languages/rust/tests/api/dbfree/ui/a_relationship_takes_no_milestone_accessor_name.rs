use parallax::prelude::*;

#[derive(Entity)]
#[parallax(table = "orders")]
pub struct Order {
    #[parallax(primary_key)]
    pub id: i64,
    pub customer_id: i64,
}

#[derive(Entity)]
#[parallax(table = "a")]
#[parallax(one_to_many(tx_start: Order, join(id = customer_id)))]
pub struct Started {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "b")]
#[parallax(one_to_many(tx_end: Order, join(id = customer_id)))]
pub struct Ended {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "c")]
#[parallax(one_to_many(temporal_pin: Order, join(id = customer_id)))]
pub struct Pinned {
    #[parallax(primary_key)]
    pub id: i64,
}

fn main() {}
