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
#[parallax(one_to_many(version: Order, join(id = customer_id)))]
pub struct ReservedName {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "b")]
#[parallax(reverse_of(r#to_wire: Order.id))]
pub struct ReservedRawName {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "c")]
#[parallax(one_to_many(orders: Order, join(id = customer_id)))]
pub struct CollidingCanonicalName {
    #[parallax(primary_key)]
    pub id: i64,
    pub orders: i64,
}

#[derive(Entity)]
#[parallax(table = "d")]
#[parallax(one_to_many(orders: Order, name = "purchases", join(id = customer_id)))]
pub struct CollidingToken {
    #[parallax(primary_key)]
    pub id: i64,
    #[parallax(name = "orderCount")]
    pub orders: i64,
}

#[derive(Entity)]
#[parallax(table = "e")]
#[parallax(one_to_many(orders: Order, name = "Orders", join(id = customer_id)))]
pub struct InvalidName {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(one_to_many(account: Order, name = "orders", join(id = customer_id)))]
pub struct CollidingParentToken {
    #[parallax(parent)]
    pub account: Order,
}

fn main() {}
