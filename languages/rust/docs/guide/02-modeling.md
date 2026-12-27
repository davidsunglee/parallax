# Modeling

[Getting started](01-getting-started.md) read one table. A shop needs more: orders with
lines, payments of two kinds, and prices that change over time. This chapter declares
them, and every later chapter uses them.

## Add the dependencies

Replace the `[dependencies]` section of `Cargo.toml`:

```toml
[dependencies]
parallax = { git = "https://github.com/davidsunglee/parallax", tag = "rust-v0.1.0", features = ["rust_decimal", "serde"] }
parallax-postgres = { git = "https://github.com/davidsunglee/parallax", tag = "rust-v0.1.0" }
rust_decimal = "1"
serde_json = "1"
tokio = { version = "1", features = ["macros", "rt-multi-thread"] }
```

The `rust_decimal` feature lets a field be a `Decimal`. The `serde` feature lets queries
and changes be read from JSON, which the next two chapters do.

## Declare an entity

The model gets a file of its own, `src/shop.rs`. Put the blocks of code from here to the
function `model()` in it, one after the other. The `use` lines at the top serve the whole
file.

<!-- example: modeling-customers -->
```rust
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
```
<!-- /example -->

An **entity** is a struct with a table. As before, the fields are columns, and an `Option`
is for a column that may be null.

A **value object** is data that belongs to its owner and has no key, like `Address` here.
The whole address is stored in one JSON column of the table `customer`. You read it as a
plain field: `customer.address`.

The lines above `Customer` are about the entity as a whole:

- `table` names the table.
- `index` names an index and the fields it covers. `unique` says that no two customers
  share an email. The database enforces that, not Parallax.
- `one_to_many` declares a **relationship**. A customer has many orders: those whose
  `customer_id` is the customer's `id`. They come newest first.

A relationship adds no field to the struct. The derive makes a trait,
`CustomerRelationships`, whose `orders()` method gets the orders of a customer you read.
[Reading](03-reading.md#load-related-objects) shows it.

## Add keys and versions

<!-- example: modeling-orders -->
```rust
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
```
<!-- /example -->

`reverse_of` gives an order its way back to the customer. It names the relationship on the
other side, which already says how the two join.

`key_sequence` makes the order's key come from a database sequence. The other keys in this
model are chosen by the application. `batch_size` is how many keys are reserved at a
time, so most inserts need no extra trip to the database for a key.

`optimistic_locking` gives the table a version column. Parallax adds one to it each time
it changes the row, and uses it to notice that someone else changed an order first. The
version is not a field, because the application never sets it.
[Writing](04-writing.md#refuse-an-outdated-change) shows what it is for.

## Share a table between kinds

A payment is made by card or by transfer. Both have an order and an amount, and each has a
field of its own.

<!-- example: modeling-payments -->
```rust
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
```
<!-- /example -->

All three structs share the table `payment`. Its `kind` column holds the `tag_value` of
each row. A card payment holds its `Payment` in the field marked `parent`, and you still
read an inherited field directly: `card.amount`.

## Keep history

A price has a past, and may have a future. With `temporality = bitemporal`, Parallax keeps
both:

<!-- example: modeling-prices -->
```rust
#[derive(Entity)]
#[parallax(table = "price", temporality = bitemporal)]
pub struct Price {
    #[parallax(primary_key)]
    pub sku: String,
    #[parallax(numeric(10, 2))]
    pub amount: Decimal,
}
```
<!-- /example -->

Each row of the table has a span of two times. **Valid time** is when a price applies.
**Transaction time** is when the shop's records said so. When a price changes later,
Parallax closes the old row and adds new ones. So the shop can still answer what it thought
in January that the price would be in May. An entity without `temporality` keeps only its
latest state.

## Build the model

The last function of `src/shop.rs` lists the structs:

<!-- example: modeling-model -->
```rust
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
```
<!-- /example -->

List every entity. A value object comes in with the entity that has it. `build()` checks the
declarations against each other. For example, `Customer` has a relationship to `Order`, so
it cannot be alone. This function is not part of the shop, and only shows the mistake:

<!-- example: modeling-mistake -->
```rust
use parallax::BuildError;
use parallax::prelude::*;

use crate::shop::Customer;

fn customers_alone() -> Result<TypedModel, BuildError> {
    TypedModel::builder().entity::<Customer>().build()
}
```
<!-- /example -->

Its error says where the problem is and what it is:

```text
model refused, 1 issue:
  Customer.orders  metamodel-unresolved-entity-reference  no declaration resolves to the entity Order
```

Call `model()` in a unit test. It needs no database.

[Declarations](../../spec/declarations.md) has the other keys and field types. A timestamp
here is a `parallax::Timestamp`. If your application uses `jiff` or `uuid`, turn on the
feature of that name and use their types instead.

## Create the tables

Parallax does not create tables, so run
[`tables.sql`](../../tests/api/db/tests/shop/tables.sql) in the `shop` database. It
**drops the schema `shop`**, with the table of the last chapter, and makes it again with a
few rows in each table. Run it again whenever you want those rows back:

```bash
psql --host localhost --username postgres --dbname shop --file tables.sql
```

The table of prices has columns that no field names. They hold the two times, under names
that Parallax gives them. A [binding](../../../../core/spec/m-database-binding.md) says
where the tables are, and can give a table another name.

## Run it

Replace `src/main.rs`. Its first line is `mod shop;`, and this follows:

<!-- example: modeling-program -->
```rust
use std::env;
use std::error::Error;

use parallax::prelude::*;
use parallax::{Database, Password, ScopedDatabase};
use parallax_postgres::{PostgresAdapter, PostgresBinding, PostgresEndpoint};

use crate::shop::Customer;

async fn print_customers(db: &ScopedDatabase) -> Result<(), parallax::Error> {
    let query = Customer::all().order_by(|c| c.name.asc());
    for customer in &db.find(query).await? {
        let city = customer.address.as_ref().map(|address| &*address.city);
        println!("{} of {}", customer.name, city.unwrap_or("no known city"));
    }
    Ok(())
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let binding = PostgresBinding::default().default_schema("shop");
    let password = Password::new(env::var("SHOP_PASSWORD")?);
    let writer = PostgresEndpoint::new(env::var("SHOP_DATABASE")?, password);
    let adapter = PostgresAdapter::builder(writer).build();

    let database = Database::connect(adapter, crate::shop::model()?, binding).await?;
    let db = database.using_database_login();
    print_customers(&db).await?;
    Ok(())
}
```
<!-- /example -->

It uses the same two environment variables as before, and prints:

```text
Ada Lovelace of London
Alan Turing of no known city
Grace Hopper of New York
```

This is the program for the rest of the guide. Most of the later examples are functions like
`print_customers`. Put them in `src/main.rs` and call them from `main`. Each example starts
with the `use` lines it needs, so leave out those the file already has.

Next: [Reading](03-reading.md).
