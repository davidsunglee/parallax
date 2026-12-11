mod common;

use std::time::Duration;

use common::{column, database, eventually, open, statement};
use parallax_core::{
    AccessMode, Category, Invalidation, IsolationLevel, NeutralType, PortError, Release,
    TransactionEnd, TxnMode, Value,
};
use tokio::time::timeout;

const WRITABLE: TxnMode = TxnMode {
    access: AccessMode::ReadWrite,
    isolation: IsolationLevel::ReadCommitted,
};

const READ_ONLY: TxnMode = TxnMode {
    access: AccessMode::ReadOnly,
    isolation: IsolationLevel::ReadCommitted,
};

fn category(error: &PortError) -> Option<Category> {
    match error {
        PortError::Database(error) => error.category(),
        _ => None,
    }
}

async fn counted(database: &parallax_fixture_db::TestDatabase, sql: &str) -> String {
    database.query(sql).await[0][0].clone().unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_transaction_begins_at_each_level_in_each_access_mode() {
    let database = database().await;
    let runtime = open(database.endpoint()).await.unwrap();
    for (isolation, level) in [
        (IsolationLevel::ReadCommitted, "read committed"),
        (IsolationLevel::RepeatableRead, "repeatable read"),
        (IsolationLevel::Serializable, "serializable"),
    ] {
        for (access, read_only) in [(AccessMode::ReadOnly, "on"), (AccessMode::ReadWrite, "off")] {
            let lease = runtime.acquire().await.unwrap();
            lease.begin(TxnMode { access, isolation }).await.unwrap();
            let began = column(
                lease.as_ref(),
                "select current_setting('transaction_isolation') || ' ' || current_setting('transaction_read_only')",
                [],
                NeutralType::String,
            )
            .await
            .unwrap();
            assert_eq!(began, [Value::String(format!("{level} {read_only}"))]);
            lease.finish(TransactionEnd::Rollback).await.unwrap();
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_repeatable_read_snapshot_is_taken_by_the_first_statement_not_the_begin() {
    let database = database().await;
    database
        .query("create table notes (id bigint primary key)")
        .await;
    let runtime = open(database.endpoint()).await.unwrap();
    let lease = runtime.acquire().await.unwrap();
    lease
        .begin(TxnMode {
            access: AccessMode::ReadOnly,
            isolation: IsolationLevel::RepeatableRead,
        })
        .await
        .unwrap();
    database.query("insert into notes values (1)").await;
    let count = "select count(*)::int from notes";
    let seen = column(lease.as_ref(), count, [], NeutralType::Int32).await;
    assert_eq!(seen.unwrap(), [Value::Int32(1)]);
    database.query("insert into notes values (2)").await;
    let seen = column(lease.as_ref(), count, [], NeutralType::Int32).await;
    assert_eq!(seen.unwrap(), [Value::Int32(1)]);
    lease.finish(TransactionEnd::Rollback).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_committed_transaction_persists_its_writes() {
    let database = database().await;
    database
        .query("create table notes (id bigint primary key)")
        .await;
    let runtime = open(database.endpoint()).await.unwrap();
    let lease = runtime.acquire().await.unwrap();
    lease.begin(WRITABLE).await.unwrap();
    lease
        .execute_count(&statement(
            "insert into notes values (?)",
            [Value::Int64(1)],
        ))
        .await
        .unwrap();
    assert_eq!(
        lease.finish(TransactionEnd::Commit).await.unwrap(),
        Release::Returned
    );
    assert_eq!(counted(&database, "select count(*) from notes").await, "1");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rolled_back_transaction_discards_its_writes() {
    let database = database().await;
    database
        .query("create table notes (id bigint primary key)")
        .await;
    let runtime = open(database.endpoint()).await.unwrap();
    let lease = runtime.acquire().await.unwrap();
    lease.begin(WRITABLE).await.unwrap();
    lease
        .execute_count(&statement(
            "insert into notes values (?)",
            [Value::Int64(1)],
        ))
        .await
        .unwrap();
    assert_eq!(
        lease.finish(TransactionEnd::Rollback).await.unwrap(),
        Release::Returned
    );
    assert_eq!(counted(&database, "select count(*) from notes").await, "0");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_commit_runs_to_completion_when_its_future_is_dropped() {
    let database = database().await;
    database
        .query("create table notes (id bigint primary key)")
        .await;
    let runtime = open(database.endpoint()).await.unwrap();
    let lease = runtime.acquire().await.unwrap();
    lease.begin(WRITABLE).await.unwrap();
    lease
        .execute_count(&statement(
            "insert into notes values (?)",
            [Value::Int64(1)],
        ))
        .await
        .unwrap();
    drop(lease.finish(TransactionEnd::Commit));
    eventually("the dropped commit completing", || async {
        counted(&database, "select count(*) from notes").await == "1"
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_only_transaction_refuses_a_write() {
    let database = database().await;
    database
        .query("create table notes (id bigint primary key)")
        .await;
    let runtime = open(database.endpoint()).await.unwrap();
    let lease = runtime.acquire().await.unwrap();
    lease.begin(READ_ONLY).await.unwrap();
    let refused = lease
        .execute_count(&statement(
            "insert into notes values (?)",
            [Value::Int64(1)],
        ))
        .await
        .unwrap_err();
    assert!(refused.to_string().contains("read-only"), "{refused}");
    assert_eq!(
        lease.finish(TransactionEnd::Rollback).await.unwrap(),
        Release::Returned
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_commit_the_server_refuses_fails_and_discards_the_connection() {
    let database = database().await;
    database
        .query("create table notes (id bigint, constraint notes_unique unique (id) deferrable initially deferred)")
        .await;
    let runtime = open(database.endpoint().max_size(1)).await.unwrap();
    let lease = runtime.acquire().await.unwrap();
    lease.begin(WRITABLE).await.unwrap();
    lease
        .execute_count(&statement(
            "insert into notes values (?), (?)",
            [Value::Int64(1), Value::Int64(1)],
        ))
        .await
        .unwrap();
    let refused = lease.finish(TransactionEnd::Commit).await.unwrap_err();
    assert_eq!(category(&refused), Some(Category::UniqueViolation));
    assert_eq!(counted(&database, "select count(*) from notes").await, "0");
    let replacement = runtime.acquire().await.unwrap();
    let read = column(replacement.as_ref(), "select 1", [], NeutralType::Int32).await;
    assert_eq!(read.unwrap(), [Value::Int32(1)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_transaction_with_an_abandoned_statement_is_never_committed() {
    let database = database().await;
    database
        .query("create table notes (id bigint primary key)")
        .await;
    let runtime = open(database.endpoint()).await.unwrap();
    let lease = runtime.acquire().await.unwrap();
    lease.begin(WRITABLE).await.unwrap();
    lease
        .execute_count(&statement(
            "insert into notes values (?)",
            [Value::Int64(1)],
        ))
        .await
        .unwrap();
    let abandoned = timeout(
        Duration::from_millis(100),
        lease.execute_rows(&statement("select pg_sleep(30)", [])),
    )
    .await;
    assert!(abandoned.is_err());
    let refused = lease.finish(TransactionEnd::Commit).await.unwrap_err();
    assert!(refused.to_string().contains("abandoned"), "{refused}");
    eventually("the suspect session closing", || async {
        counted(
            &database,
            "select count(*) from pg_stat_activity where datname = current_database() and pid <> pg_backend_pid() and query like '%pg_sleep%'",
        )
        .await
            == "0"
    })
    .await;
    assert_eq!(counted(&database, "select count(*) from notes").await, "0");
}

#[tokio::test(flavor = "multi_thread")]
async fn rolling_back_after_an_abandoned_statement_discards_the_connection() {
    let database = database().await;
    let runtime = open(database.endpoint()).await.unwrap();
    let lease = runtime.acquire().await.unwrap();
    lease.begin(READ_ONLY).await.unwrap();
    let abandoned = timeout(
        Duration::from_millis(100),
        lease.execute_rows(&statement("select pg_sleep(30)", [])),
    )
    .await;
    assert!(abandoned.is_err());
    assert_eq!(
        lease.finish(TransactionEnd::Rollback).await.unwrap(),
        Release::Invalidated(Invalidation::Suspect)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lease_released_inside_its_transaction_is_discarded() {
    let database = database().await;
    let runtime = open(database.endpoint()).await.unwrap();
    let lease = runtime.acquire().await.unwrap();
    lease.begin(WRITABLE).await.unwrap();
    assert_eq!(lease.release(), Release::Invalidated(Invalidation::Suspect));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_transaction_command_discards_the_connection() {
    let database = database().await;
    let runtime = open(database.endpoint().max_size(1)).await.unwrap();
    let lease = runtime.acquire().await.unwrap();
    lease.begin(WRITABLE).await.unwrap();
    database.terminate_sessions().await;
    let refused = lease.finish(TransactionEnd::Rollback).await;
    assert!(refused.is_err());
    let replacement = runtime.acquire().await.unwrap();
    let read = column(replacement.as_ref(), "select 1", [], NeutralType::Int32).await;
    assert_eq!(read.unwrap(), [Value::Int32(1)]);
}

#[test]
fn a_transaction_finished_after_its_pool_runtime_stopped_reports_a_failure() {
    let pool_runtime = tokio::runtime::Runtime::new().unwrap();
    let (database, lease) = pool_runtime.block_on(async {
        let database = database().await;
        let runtime = open(database.endpoint()).await.unwrap();
        let lease = runtime.acquire().await.unwrap();
        lease.begin(WRITABLE).await.unwrap();
        (database, lease)
    });
    pool_runtime.shutdown_background();
    let caller = tokio::runtime::Runtime::new().unwrap();
    let finished = caller.block_on(lease.finish(TransactionEnd::Commit));
    assert!(
        matches!(finished, Err(PortError::Database(_))),
        "{finished:?}"
    );
    drop(database);
}

#[test]
fn a_wait_runs_on_the_pool_runtime_whatever_polls_it() {
    let pool_runtime = tokio::runtime::Runtime::new().unwrap();
    let (database, runtime) = pool_runtime.block_on(async {
        let database = database().await;
        let runtime = open(database.endpoint()).await.unwrap();
        (database, runtime)
    });
    let caller_without_timers = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    caller_without_timers.block_on(runtime.wait(Duration::from_millis(1)));
    drop((runtime, database));
}
