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
#[parallax(reverse_of(customer: Customer.orders))]
pub struct Order {
    #[parallax(primary_key)]
    pub id: i64,
    pub customer_id: i64,
    pub status: String,
}

fn is_open(o: &OrderFields) -> parallax::Predicate<Order> {
    o.status.eq("open")
}

fn main() {
    let _ = Order::filter(is_open);
    let _ = Customer::filter(|c| c.orders().any(|o| is_open(o)));
}
