//! The shop the usage guide's pages work on: the module they tell a reader to
//! write as `shop.rs`, and the database its script makes.

#![allow(dead_code, reason = "each test binary uses its own share of the shop")]

use parallax::prelude::*;
use parallax::{Database, ScopedDatabase, Timestamp};
use parallax_fixture_db::{PINNED_POSTGRES, TestDatabase, provisioner};
use parallax_postgres::{PostgresAdapter, PostgresBinding};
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

pub fn model() -> Result<TypedModel, parallax::BuildError> {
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

pub fn binding() -> PostgresBinding {
    PostgresBinding::default().default_schema("shop")
}

/// A database as the shop's script leaves it.
pub async fn database() -> TestDatabase {
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    database.query(include_str!("tables.sql")).await;
    database
}

pub fn adapter(database: &TestDatabase) -> PostgresAdapter {
    PostgresAdapter::builder(database.endpoint().max_size(2)).build()
}

pub async fn connect(database: &TestDatabase) -> Database {
    Database::connect(adapter(database), model().unwrap(), binding())
        .await
        .unwrap()
}

/// The shop's database, and a scope that works in it as the login.
pub async fn open() -> (TestDatabase, ScopedDatabase) {
    let database = database().await;
    let scope = connect(&database).await.using_database_login();
    (database, scope)
}
