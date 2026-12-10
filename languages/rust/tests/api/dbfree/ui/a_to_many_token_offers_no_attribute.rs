use parallax::prelude::*;

#[derive(Entity)]
#[parallax(table = "customer")]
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
    pub total: i64,
}

fn main() {
    let _ = Customer::filter(|c| c.orders().total.ge(5));
}
