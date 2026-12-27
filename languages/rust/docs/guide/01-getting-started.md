# Getting started

This chapter takes you from an empty PostgreSQL database to a program that reads one row
of it as a struct of your own.

## Depend on Parallax

In a new package (`cargo new shop`), replace the empty `[dependencies]` section of
`Cargo.toml` with this one:

```toml
[dependencies]
parallax = { git = "https://github.com/davidsunglee/parallax", tag = "rust-v0.1.0" }
parallax-postgres = { git = "https://github.com/davidsunglee/parallax", tag = "rust-v0.1.0" }
tokio = { version = "1", features = ["macros", "rt-multi-thread"] }
```

**Do not run `cargo add parallax`.** The crates are not on crates.io, and the `parallax`
there is an unrelated framework.

`parallax` is the API you call, and `parallax-postgres` connects it to PostgreSQL. Give
every Parallax crate the same `git` and `tag`. Cargo treats two tags as two different
packages, so the types of one would not fit the other. To upgrade, change every tag
together. The [release notes](../releases.md) say what each release changes. If Cargo
cannot find a tag, that release is not published yet.

You need a Rust toolchain no older than the `rust-version` in the
[workspace manifest](../../Cargo.toml), and a C compiler, which the build of the
adapter's TLS library uses.

## Create a table

Parallax does not create or change tables. Create an empty database, then run
[`shop.sql`](../../tests/api/db/tests/guide/shop.sql) in it. The script makes a schema
`shop` with one table, `customer`, and adds one row:

```bash
createdb --host localhost --username postgres shop
psql --host localhost --username postgres --dbname shop --file shop.sql
```

## Read a row

Put this in `src/main.rs`. It is the whole program:

<!-- example: first-read -->
```rust
use std::env;
use std::error::Error;

use parallax::prelude::*;
use parallax::{Database, Password};
use parallax_postgres::{PostgresAdapter, PostgresBinding, PostgresEndpoint};

#[derive(Entity)]
#[parallax(table = "customer")]
struct Customer {
    #[parallax(primary_key)]
    id: i64,
    #[parallax(max_length = 100)]
    name: String,
    email: Option<String>,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let model = TypedModel::builder().entity::<Customer>().build()?;
    let binding = PostgresBinding::default().default_schema("shop");
    let password = Password::new(env::var("SHOP_PASSWORD")?);
    let writer = PostgresEndpoint::new(env::var("SHOP_DATABASE")?, password);
    let adapter = PostgresAdapter::builder(writer).build();

    let database = Database::connect(adapter, model, binding).await?;
    let db = database.using_database_login();

    let customer = db.find(Customer::filter(|c| c.id.eq(1))).one().await?;
    println!(
        "{}: {}",
        customer.name,
        customer.email.as_deref().unwrap_or("no email")
    );
    Ok(())
}
```
<!-- /example -->

Tell it where the database is and how to log in, then run it:

```bash
export SHOP_DATABASE="host=localhost user=postgres dbname=shop"
export SHOP_PASSWORD="your password"
cargo run
```

It prints `Ada Lovelace: ada@example.com`.

## What the program does

**It declares an entity.** `#[derive(Entity)]` maps the struct to a table and each of its
fields to a column. A column may be null only where the field is an `Option`, as `email` is. The
struct is yours: a read fills it in, and you use its fields directly.
[Declarations](../../spec/declarations.md) lists everything a struct can declare.

**It builds a model.** `TypedModel::builder()` takes each entity and `build()` checks them
together. A mistake that spans entities is an error here, before any connection.

**It says where the tables are.** The struct names its table but not the schema, because
that belongs to a deployment. `PostgresBinding` supplies it: here every table is in `shop`.

**It says how to connect.** A `PostgresEndpoint` is a connection string and a credential.
Keep the password out of the string, which is refused if it holds one. Building the
endpoint and the adapter opens nothing. An endpoint without root certificates connects
without TLS. For a database across a network, add them as
[Connecting](../../spec/execution.md#connecting) shows.

**It connects.** Awaiting `Database::connect` checks the binding against the model and
proves that the database can be reached, so a wrong address or password fails at startup.
Keep one `Database` for the whole process. It owns the connection pool, and clones share
it.

**It chooses who the work runs as.** A `Database` has no method that reads or writes.
`using_database_login()` returns a `ScopedDatabase` whose work runs as the login in the
connection string.
[Identity and options](../../spec/execution.md#identity-and-options) covers running each
request as a user of your application.

**It reads.** `Customer::filter(..)` builds a query and runs nothing. The closure gets a
token for each field, and the compiler refuses a comparison with a value of the wrong
type. `db.find(..)` is a request, which runs when it is awaited. `.one()` expects exactly
one row, and fails if there is none or more than one. `.optional()` allows none, and
without either you get every row. [Queries and results](../../spec/queries-and-results.md)
describes the rest.
