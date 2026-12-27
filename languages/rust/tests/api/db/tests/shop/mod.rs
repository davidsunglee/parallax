//! The shop the usage guide's pages work on: the module they tell a reader to
//! write as `shop.rs`, which is [`model`], and the database its script makes.

#![allow(dead_code, reason = "each test binary uses its own share of the shop")]

mod model;

use parallax::{Database, ScopedDatabase};
use parallax_fixture_db::{PINNED_POSTGRES, TestDatabase, provisioner};
use parallax_lifecycle_recorder::LifecycleRecorder;
use parallax_postgres::{PostgresAdapter, PostgresBinding};

pub use model::*;

pub fn binding() -> PostgresBinding {
    PostgresBinding::default().default_schema("shop")
}

/// A database holding what the shop's script leaves in it. The first row of each
/// table with a numeric key is stored last, so that a read states the order it
/// is held to.
pub async fn database() -> TestDatabase {
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    database.query(include_str!("tables.sql")).await;
    database
        .query(
            "update shop.customer set id = id where id = 1; \
             update shop.orders set id = id where id = 1; \
             update shop.order_line set id = id where id = 10; \
             update shop.payment set id = id where id = 1",
        )
        .await;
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

/// What [`open`] answers, with a record of what the scope runs.
pub async fn open_recorded() -> (TestDatabase, ScopedDatabase, LifecycleRecorder) {
    let database = database().await;
    let recorder = LifecycleRecorder::default();
    let connected = Database::connect(adapter(&database), model().unwrap(), binding())
        .add_lifecycle_provider(recorder.clone())
        .await
        .unwrap();
    (database, connected.using_database_login(), recorder)
}
