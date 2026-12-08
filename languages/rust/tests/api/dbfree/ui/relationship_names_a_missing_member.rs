use parallax::prelude::*;

#[derive(Entity)]
#[parallax(table = "customers")]
#[parallax(one_to_many(orders: Order, join(id = customer_id)))]
pub struct Customer {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "orders")]
pub struct Order {
    #[parallax(primary_key)]
    pub id: i64,
    pub customer_id: i64,
}

#[derive(Entity)]
#[parallax(table = "a")]
#[parallax(many_to_one(customer: Customer, join(customer_ref = id)))]
pub struct MissingJoinSource {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "b")]
#[parallax(one_to_many(orders: Order, join(id = buyer_id)))]
pub struct MissingJoinTarget {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "c")]
#[parallax(one_to_many(orders: Order, join(id = customer_id), order_by(placed_at)))]
pub struct MissingOrderTerm {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "d")]
#[parallax(reverse_of(customer: Customer.purchases))]
pub struct MissingReversePeer {
    #[parallax(primary_key)]
    pub id: i64,
}

fn main() {}
