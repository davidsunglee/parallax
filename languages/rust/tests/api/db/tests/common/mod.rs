#![allow(
    dead_code,
    reason = "each test binary uses its own share of these helpers"
)]

use std::fmt;

use parallax::prelude::*;
use parallax::{Database, ErrorKind, ScopedDatabase};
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
}

impl From<parallax::Error> for AppError {
    fn from(error: parallax::Error) -> Self {
        Self::Parallax(error)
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

/// The text of each statement [`log_writes`] recorded, in the order they ran.
pub async fn logged_writes(database: &TestDatabase) -> Vec<String> {
    database
        .query("select statement from px.write_log order by position")
        .await
        .into_iter()
        .filter_map(|row| row.into_iter().next().flatten())
        .collect()
}
