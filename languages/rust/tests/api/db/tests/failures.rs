mod common;

use std::error::Error as _;
use std::time::Duration;

use common::{AppError, Reading, Wallet, binding, database, failure, model, scope};
use parallax::prelude::*;
use parallax::{Database, ErrorKind};
use parallax_postgres::PostgresAdapter;

#[tokio::test(flavor = "multi_thread")]
async fn a_statement_failure_carries_the_database_detail() {
    let database = database().await;
    let db = scope(&database).await;
    database.query("drop table px.reading").await;
    let error = db.find(Reading::all()).await.unwrap_err();
    assert_eq!(
        (error.kind(), error.code(), error.is_transient()),
        (ErrorKind::Database, "database-statement-failed", false)
    );
    let detail = error.as_database_error().unwrap();
    assert_eq!(detail.native_code(), Some("42P01"));
    assert!(error.source().is_some());
    assert!(format!("{error:?}").contains("database-statement-failed"));
    assert!(error.to_string().starts_with("[database-statement-failed]"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_that_cannot_get_a_connection_in_time_is_unavailable_and_transient() {
    let database = database().await;
    let adapter = PostgresAdapter::builder(database.endpoint().max_size(1))
        .acquire_timeout(Duration::from_millis(200))
        .build();
    let db = Database::connect(adapter, model(), binding())
        .await
        .unwrap()
        .using_database_login();
    let starved = db
        .transact(async |_| Ok::<_, AppError>(db.find(Wallet::all()).await.unwrap_err()))
        .await
        .unwrap();
    assert_eq!(
        (starved.kind(), starved.code(), starved.is_transient()),
        (ErrorKind::Unavailable, "connection-unavailable", true)
    );
    assert!(starved.source().is_some());
    assert!(starved.as_database_error().is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_adapter_configured_wrongly_is_refused_at_connect() {
    let database = database().await;
    let adapter = PostgresAdapter::builder(database.endpoint())
        .acquire_timeout(Duration::ZERO)
        .build();
    assert_eq!(
        failure(Database::connect(adapter, model(), binding()).await),
        (ErrorKind::Usage, "database-configuration-invalid")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_node_is_a_cheap_handle_that_outlives_its_snapshot() {
    let database = database().await;
    let db = scope(&database).await;
    let node = {
        let snapshot = db.find(Wallet::filter(|w| w.id.eq(2))).await.unwrap();
        snapshot.first().unwrap().clone()
    };
    assert_eq!(node.owner, "grace");
}
