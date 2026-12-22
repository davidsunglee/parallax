mod common;

use std::num::NonZeroUsize;

use common::{WriterLeases, column, database, statement};
use parallax_core::{DatabaseAdapter, NeutralType, PortConnection, ResourceReportSink, Value};
use parallax_postgres::PostgresAdapter;

/// The texts of this test's statements prepared on `lease`'s session.
async fn prepared(lease: &dyn PortConnection) -> Vec<Value> {
    column(
        lease,
        "select statement from pg_prepared_statements \
         where statement like 'select cast($1 as integer) + %' order by prepare_time",
        [],
        NeutralType::String,
    )
    .await
    .unwrap()
}

async fn select(lease: &dyn PortConnection, value: i32) {
    let sql = format!("select cast(? as integer) + {value}");
    column(lease, &sql, [Value::Int32(1)], NeutralType::Int32)
        .await
        .unwrap();
}

fn text(value: i32) -> Value {
    Value::String(format!("select cast($1 as integer) + {value}"))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_statement_is_prepared_once_per_connection_and_reused() {
    let database = database().await;
    let runtime = common::open(database.endpoint().max_size(1)).await.unwrap();
    let lease = runtime.login_source().lease(None).await.unwrap();
    select(lease.as_ref(), 1).await;
    select(lease.as_ref(), 1).await;
    assert_eq!(prepared(lease.as_ref()).await, [text(1)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_full_cache_closes_its_least_recently_used_statement() {
    let database = database().await;
    let runtime = PostgresAdapter::builder(database.endpoint().max_size(1))
        .build()
        .open(NonZeroUsize::new(3).unwrap(), ResourceReportSink::inert())
        .await
        .unwrap();
    let lease = runtime.login_source().lease(None).await.unwrap();
    select(lease.as_ref(), 1).await;
    select(lease.as_ref(), 2).await;
    select(lease.as_ref(), 1).await;
    select(lease.as_ref(), 3).await;
    assert_eq!(prepared(lease.as_ref()).await, [text(1), text(3)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn statements_prepared_concurrently_on_one_connection_keep_one_copy() {
    let database = database().await;
    let runtime = common::open(database.endpoint().max_size(1)).await.unwrap();
    let lease = runtime.login_source().lease(None).await.unwrap();
    tokio::join!(select(lease.as_ref(), 4), select(lease.as_ref(), 4));
    assert_eq!(prepared(lease.as_ref()).await, [text(4)]);
    let reused = statement("select cast(? as integer) + 4", [Value::Int32(2)]);
    assert_eq!(lease.execute_rows(&reused).await.unwrap().len(), 1);
}
