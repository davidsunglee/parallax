use parallax::prelude::*;
use parallax::{BuildError, Timestamp};
use rust_decimal::Decimal;

#[derive(ValueObject)]
pub struct Address {
    pub street: String,
    pub city: String,
    pub postcode: Option<String>,
}

#[derive(Entity)]
#[parallax(table = "customer")]
#[parallax(index("customer_email", attributes(email), unique))]
#[parallax(one_to_many(orders: Order, join(id = customer_id), order_by(placed_at.desc())))]
pub struct Customer {
    #[parallax(primary_key)]
    pub id: i64,
    #[parallax(max_length = 100)]
    pub name: String,
    pub email: Option<String>,
    pub address: Option<Address>,
}

#[derive(Entity)]
#[parallax(table = "orders", optimistic_locking(version: i64))]
#[parallax(reverse_of(customer: Customer.orders))]
#[parallax(one_to_many(lines: OrderLine, join(id = order_id), order_by(line_no)))]
pub struct Order {
    #[parallax(
        primary_key,
        key_sequence("order_id", batch_size = 50, initial_value = 1000)
    )]
    pub id: i64,
    pub customer_id: i64,
    #[parallax(max_length = 20)]
    pub status: String,
    #[parallax(numeric(10, 2))]
    pub total: Decimal,
    pub placed_at: Timestamp,
    pub note: Option<String>,
}

#[derive(Entity)]
#[parallax(table = "order_line")]
#[parallax(reverse_of(order: Order.lines))]
pub struct OrderLine {
    #[parallax(primary_key)]
    pub id: i64,
    pub order_id: i64,
    pub line_no: i32,
    pub product: String,
    pub quantity: i32,
}

#[derive(Entity)]
#[parallax(table = "payment", strategy = table_per_hierarchy, tag(column = "kind"))]
#[parallax(variants(CardPayment, BankTransfer))]
pub struct Payment {
    #[parallax(primary_key)]
    pub id: i64,
    pub order_id: i64,
    #[parallax(numeric(10, 2))]
    pub amount: Decimal,
}

#[derive(Entity)]
#[parallax(tag_value = "card")]
pub struct CardPayment {
    #[parallax(parent)]
    pub payment: Payment,
    pub last_four: String,
}

#[derive(Entity)]
#[parallax(tag_value = "transfer")]
pub struct BankTransfer {
    #[parallax(parent)]
    pub payment: Payment,
    pub reference: String,
}

#[derive(Entity)]
#[parallax(table = "price", temporality = bitemporal)]
pub struct Price {
    #[parallax(primary_key)]
    pub sku: String,
    #[parallax(numeric(10, 2))]
    pub amount: Decimal,
}

pub fn model() -> Result<TypedModel, BuildError> {
    TypedModel::builder()
        .entity::<Customer>()
        .entity::<Order>()
        .entity::<OrderLine>()
        .entity::<Payment>()
        .entity::<CardPayment>()
        .entity::<BankTransfer>()
        .entity::<Price>()
        .build()
}
