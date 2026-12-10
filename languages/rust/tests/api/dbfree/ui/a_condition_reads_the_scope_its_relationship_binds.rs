use parallax::prelude::*;

#[derive(Entity)]
#[parallax(table = "customer")]
#[parallax(one_to_many(orders: Order, join(id = customer_id)))]
pub struct Customer {
    #[parallax(primary_key)]
    pub id: i64,
    pub name: String,
}

#[derive(Entity)]
#[parallax(table = "orders")]
#[parallax(reverse_of(customer: Customer.orders))]
pub struct Order {
    #[parallax(primary_key)]
    pub id: i64,
    pub customer_id: i64,
}

fn main() {
    let _ = Customer::filter(|c| c.orders().any(|_| c.name.eq("Ada")));
    let _ = Order::filter(|o| o.customer().exists_where(|_| o.id.eq(1)));
}
