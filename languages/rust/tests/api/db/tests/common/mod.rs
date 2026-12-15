#![allow(
    dead_code,
    reason = "each test binary uses its own share of these helpers"
)]

use std::fmt;
use std::future::Future;
use std::time::Duration;

use parallax::prelude::*;
use parallax::{
    CheckedSnapshotStream, Database, Error, ErrorKind, InvalidRoot, Node, Representation,
    ScopedDatabase, SnapshotStream,
};
pub use parallax_fixture_db::TestDatabase;
use parallax_fixture_db::{PINNED_POSTGRES, provisioner};
use parallax_postgres::{PostgresAdapter, PostgresBinding};

/// An entity whose key is declared after another field, so its member order
/// and its table order differ.
#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "wallet")]
pub struct Wallet {
    pub owner: String,
    #[parallax(primary_key)]
    pub id: i64,
    pub balance: i64,
    pub note: Option<String>,
}

/// An entity with a field of each other scalar type a read carries.
#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "reading")]
pub struct Reading {
    #[parallax(primary_key)]
    pub id: i32,
    pub flagged: bool,
    pub ratio: f32,
    pub measure: f64,
    pub sensor: Option<i32>,
    pub previous: Option<i64>,
    pub checked: Option<bool>,
    pub drift: Option<f32>,
    pub gain: Option<f64>,
}

pub fn model() -> TypedModel {
    TypedModel::builder()
        .entity::<Wallet>()
        .entity::<Reading>()
        .build()
        .unwrap()
}

pub fn binding() -> PostgresBinding {
    PostgresBinding::default().default_schema("px")
}

/// A database holding the model's tables, with two wallets and a reading.
pub async fn database() -> TestDatabase {
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    database
        .create_tables(model().domain_model(), binding())
        .await;
    database
        .query(
            "insert into px.wallet (id, owner, balance, note) values \
             (1, 'ada', 100, null), (2, 'grace', 250, 'savings'); \
             insert into px.reading values (7, true, 0.5, 2.25, 3, 40, false, 1.5, 0.125)",
        )
        .await;
    database
}

pub fn adapter(database: &TestDatabase) -> PostgresAdapter {
    PostgresAdapter::builder(database.endpoint().max_size(2)).build()
}

pub async fn connect(database: &TestDatabase) -> Database {
    Database::connect(adapter(database), model(), binding())
        .await
        .unwrap()
}

pub async fn scope(database: &TestDatabase) -> ScopedDatabase {
    connect(database).await.using_database_login()
}

pub fn ada() -> Wallet {
    Wallet {
        owner: "ada".to_owned(),
        id: 1,
        balance: 100,
        note: None,
    }
}

pub fn grace() -> Wallet {
    Wallet {
        owner: "grace".to_owned(),
        id: 2,
        balance: 250,
        note: Some("savings".to_owned()),
    }
}

/// An application's error, which a transaction's closure returns.
#[derive(Debug)]
pub enum AppError {
    Parallax(parallax::Error),
    Declined,
    PriceChanged(parallax::Error),
}

impl From<parallax::Error> for AppError {
    fn from(error: parallax::Error) -> Self {
        Self::Parallax(error)
    }
}

impl parallax::TransactionError for AppError {
    fn parallax_error(&self) -> Option<&parallax::Error> {
        match self {
            Self::Parallax(error) => Some(error),
            Self::Declined | Self::PriceChanged(_) => None,
        }
    }
}

impl fmt::Display for AppError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self, formatter)
    }
}

/// The kind and code of a Parallax failure.
pub fn failure<T: fmt::Debug>(result: Result<T, parallax::Error>) -> (ErrorKind, &'static str) {
    let error = result.unwrap_err();
    (error.kind(), error.code())
}

/// The kind and code of a Parallax failure an application's error carries.
pub fn app_failure<T: fmt::Debug>(result: Result<T, AppError>) -> (ErrorKind, &'static str) {
    match result {
        Err(AppError::Parallax(error)) => (error.kind(), error.code()),
        other => panic!("expected a Parallax failure, got {other:?}"),
    }
}

pub async fn stored_rows(database: &TestDatabase, sql: &str) -> Vec<String> {
    database
        .query(sql)
        .await
        .into_iter()
        .map(|row| {
            row.into_iter()
                .map(|cell| cell.unwrap_or_else(|| "null".to_owned()))
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect()
}

/// Records the text of each statement that writes `table`'s rows, once per
/// statement, in a log the server keeps beside it.
pub async fn log_writes(database: &TestDatabase, table: &str) {
    database
        .query(&format!(
            "create table if not exists px.write_log (position serial, statement text); \
             create or replace function px.log_write() returns trigger language plpgsql as \
             $$ begin insert into px.write_log (statement) values (current_query()); \
             return null; end $$; \
             create trigger log_write after insert or update or delete on {table} \
             for each statement execute function px.log_write()"
        ))
        .await;
}

/// Waits until `condition` holds, failing the test after ten seconds.
pub async fn eventually<F: Future<Output = bool>>(what: &str, mut condition: impl FnMut() -> F) {
    for _ in 0..200 {
        if condition().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("{what} never happened");
}

/// The text of each statement [`log_writes`] recorded, in the order they ran.
pub async fn logged_writes(database: &TestDatabase) -> Vec<String> {
    database
        .query("select statement from px.write_log order by position")
        .await
        .into_iter()
        .filter_map(|row| row.into_iter().next().flatten())
        .collect()
}

#[derive(Entity, Debug)]
#[parallax(table = "orders", optimistic_locking(version: i32))]
#[parallax(one_to_many(items: Item, join(id = order_id), order_by(id)))]
pub struct Order {
    #[parallax(primary_key)]
    pub id: i64,
    pub region: Option<String>,
}

/// No version member: a writable transaction's read of it takes a shared
/// row lock.
#[derive(Entity, Debug)]
#[parallax(table = "items")]
#[parallax(reverse_of(order: Order.items))]
pub struct Item {
    #[parallax(primary_key)]
    pub id: i64,
    pub order_id: i64,
}

pub fn order_model() -> TypedModel {
    TypedModel::builder()
        .entity::<Order>()
        .entity::<Item>()
        .build()
        .unwrap()
}

/// Orders 1 to 5 in the regions east, none, west, none and east. Order 1
/// holds items 10 and 11, orders 2, 3 and 5 hold one item each, and order 4
/// holds none.
pub async fn order_database() -> TestDatabase {
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    database
        .create_tables(order_model().domain_model(), binding())
        .await;
    database
        .query(
            "create extension if not exists pgrowlocks; \
             insert into px.orders (id, region, version) values \
             (1, 'east', 1), (2, null, 1), (3, 'west', 1), (4, null, 1), (5, 'east', 1); \
             insert into px.items (id, order_id) values \
             (10, 1), (11, 1), (20, 2), (30, 3), (50, 5)",
        )
        .await;
    database
}

/// A scope of the order model whose adapter holds `connections`
/// connections and waits a moment at most for one.
pub async fn order_scope(database: &TestDatabase, connections: usize) -> ScopedDatabase {
    let adapter = PostgresAdapter::builder(database.endpoint().max_size(connections))
        .acquire_timeout(Duration::from_secs(2))
        .build();
    Database::connect(adapter, order_model(), binding())
        .await
        .unwrap()
        .using_database_login()
}

/// The rows of `table` a transaction holds a row lock on, by key.
pub async fn locked(database: &TestDatabase, table: &str) -> Vec<i64> {
    database
        .query(&format!(
            "select r.id from pgrowlocks('px.{table}') l \
             join px.{table} r on r.ctid = l.locked_row order by r.id"
        ))
        .await
        .into_iter()
        .filter_map(|row| row.into_iter().next().flatten())
        .map(|id| id.parse().unwrap())
        .collect()
}

/// Every root `stream` delivers and the error it ends with, asserting that
/// it then yields nothing.
pub async fn drained<R: Representation>(
    stream: &mut SnapshotStream<'_, R>,
) -> (Vec<Node<R>>, Option<Error>) {
    drain(async || stream.try_next().await).await
}

/// Every root or invalid root `stream` delivers and the error it ends with,
/// asserting that it then yields nothing.
pub async fn drained_checked<R: Representation>(
    stream: &mut CheckedSnapshotStream<'_, R>,
) -> (Vec<Result<Node<R>, InvalidRoot>>, Option<Error>) {
    drain(async || stream.try_next().await).await
}

async fn drain<T>(
    mut next: impl AsyncFnMut() -> Result<Option<T>, Error>,
) -> (Vec<T>, Option<Error>) {
    let mut roots = Vec::new();
    let error = loop {
        match next().await {
            Ok(Some(root)) => roots.push(root),
            Ok(None) => break None,
            Err(error) => break Some(error),
        }
    };
    assert!(next().await.unwrap().is_none(), "the stream ends once");
    (roots, error)
}

/// Stores SQL NULL in `column` of the row of `table` whose `id` is the SQL
/// literal `id`, after dropping the column's not-null constraint: stored
/// state written past the framework.
pub async fn store_null(database: &TestDatabase, table: &str, column: &str, id: impl fmt::Display) {
    database
        .query(&format!(
            "alter table px.{table} alter column {column} drop not null; \
             update px.{table} set {column} = null where id = {id}"
        ))
        .await;
}

/// Stores the SQL literal `literal` in `column` of the row of `table`
/// whose `id` is the SQL literal `id`: stored state written past the
/// framework.
pub async fn store_literal(
    database: &TestDatabase,
    table: &str,
    column: &str,
    id: impl fmt::Display,
    literal: &str,
) {
    database
        .query(&format!(
            "update px.{table} set {column} = {literal} where id = {id}"
        ))
        .await;
}

/// Changes the stored type of `column` of `table` to `sql_type`, which may
/// end in the `using` clause converting its stored values.
pub async fn retype_column(database: &TestDatabase, table: &str, column: &str, sql_type: &str) {
    database
        .query(&format!(
            "alter table px.{table} alter column {column} type {sql_type}"
        ))
        .await;
}
