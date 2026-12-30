mod common;

use std::future::poll_fn;
use std::task::Poll;
use std::time::Duration;

use common::{
    RETURNED, WriterLeases, acquisition_reason, backend, column, database, eventually, finished,
    invalidated, open, open_within, refused_end, released, statement,
};
use parallax_core::{
    AccessMode, CleanupCode, ConnectionAcquisitionReason, ConnectionReleaseDisposition,
    DatabaseErrorKind, DatabasePort, IsolationLevel, NeutralType, PortConnection, PortError,
    TransactionEnd, TransactionMode, Value,
};
use tokio::time::{sleep, timeout};

const WRITABLE: TransactionMode = TransactionMode {
    access: AccessMode::ReadWrite,
    isolation: IsolationLevel::ReadCommitted,
};

const READ_ONLY: TransactionMode = TransactionMode {
    access: AccessMode::ReadOnly,
    isolation: IsolationLevel::ReadCommitted,
};

fn database_kind(error: &PortError) -> Option<DatabaseErrorKind> {
    match error {
        PortError::Database(error) => error.kind(),
        _ => None,
    }
}

async fn notes_database() -> parallax_fixture_db::TestDatabase {
    let database = database().await;
    database
        .query("create table notes (id bigint primary key)")
        .await;
    database
}

async fn transaction_with_note(runtime: &dyn DatabasePort) -> Box<dyn PortConnection> {
    let lease = runtime.login_source().lease(Some(WRITABLE)).await.unwrap();
    lease
        .execute_count(&statement(
            "insert into notes values (?)",
            [Value::Int64(1)],
        ))
        .await
        .unwrap();
    lease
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
            let lease = runtime
                .login_source()
                .lease(Some(TransactionMode { access, isolation }))
                .await
                .unwrap();
            let began = column(
                lease.as_ref(),
                "select current_setting('transaction_isolation') || ' ' || current_setting('transaction_read_only')",
                [],
                NeutralType::String,
            )
            .await
            .unwrap();
            assert_eq!(began, [Value::String(format!("{level} {read_only}"))]);
            assert_eq!(finished(lease, TransactionEnd::Rollback).await, RETURNED);
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_repeatable_read_snapshot_is_taken_by_the_first_statement_not_the_begin() {
    let database = notes_database().await;
    let runtime = open(database.endpoint()).await.unwrap();
    let lease = runtime
        .login_source()
        .lease(Some(TransactionMode {
            access: AccessMode::ReadOnly,
            isolation: IsolationLevel::RepeatableRead,
        }))
        .await
        .unwrap();
    database.query("insert into notes values (1)").await;
    let count = "select count(*)::int from notes";
    let seen = column(lease.as_ref(), count, [], NeutralType::Int32).await;
    assert_eq!(seen.unwrap(), [Value::Int32(1)]);
    database.query("insert into notes values (2)").await;
    let seen = column(lease.as_ref(), count, [], NeutralType::Int32).await;
    assert_eq!(seen.unwrap(), [Value::Int32(1)]);
    assert_eq!(finished(lease, TransactionEnd::Rollback).await, RETURNED);
}

// One thread, so that the opening is polled only where the test awaits.
#[tokio::test]
async fn a_transaction_opened_after_the_budget_is_spent_is_a_timeout_and_never_reused() {
    let database = database().await;
    // The budget bounds the leases around the late one too, so it leaves them room.
    let budget = Duration::from_secs(2);
    let runtime = open_within(database.endpoint().max_size(1), budget)
        .await
        .unwrap();
    let source = runtime.login_source();
    let warm = source.lease(None).await.unwrap();
    let session = backend(warm.as_ref()).await;
    assert_eq!(released(warm.release()).await, RETURNED);
    let mut acquiring = source.lease(Some(WRITABLE));
    let first = poll_fn(|context| Poll::Ready(acquiring.as_mut().poll(context).is_ready())).await;
    assert!(!first, "the transaction's opening awaits the server");
    // The server answers in time, and the acquisition sees it too late.
    sleep(budget + Duration::from_millis(100)).await;
    let refused = acquiring.await.err();
    assert_eq!(
        refused.as_ref().and_then(acquisition_reason),
        Some(ConnectionAcquisitionReason::Timeout)
    );
    let next = source.lease(None).await.unwrap();
    assert_ne!(backend(next.as_ref()).await, session);
}

// Keep the connection driver from finishing the opening within the first poll.
#[tokio::test]
async fn a_transaction_still_opening_when_the_runtime_closes_is_refused() {
    let database = database().await;
    let runtime = open(database.endpoint().max_size(1)).await.unwrap();
    let source = runtime.login_source();
    let mut acquiring = source.lease(Some(WRITABLE));
    let first = poll_fn(|context| Poll::Ready(acquiring.as_mut().poll(context).is_ready())).await;
    assert!(!first, "the transaction's opening awaits the server");
    runtime.close();
    let refused = acquiring.await.err();
    assert_eq!(
        refused.as_ref().and_then(acquisition_reason),
        Some(ConnectionAcquisitionReason::Closed)
    );
    eventually("every session closing", || async {
        database.sessions().await == 0
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_statement_in_a_transaction_may_outlast_the_acquisition_budget() {
    let database = database().await;
    let runtime = open_within(database.endpoint(), Duration::from_millis(500))
        .await
        .unwrap();
    let lease = runtime.login_source().lease(Some(READ_ONLY)).await.unwrap();
    let slept = column(
        lease.as_ref(),
        "select cast(pg_sleep(0.7) as text)",
        [],
        NeutralType::String,
    )
    .await;
    assert_eq!(slept.unwrap(), [Value::String(String::new())]);
    assert_eq!(finished(lease, TransactionEnd::Commit).await, RETURNED);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_committed_transaction_persists_its_writes() {
    let database = notes_database().await;
    let runtime = open(database.endpoint()).await.unwrap();
    let lease = transaction_with_note(runtime.as_ref()).await;
    assert_eq!(finished(lease, TransactionEnd::Commit).await, RETURNED);
    assert_eq!(counted(&database, "select count(*) from notes").await, "1");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rolled_back_transaction_discards_its_writes() {
    let database = notes_database().await;
    let runtime = open(database.endpoint()).await.unwrap();
    let lease = transaction_with_note(runtime.as_ref()).await;
    assert_eq!(finished(lease, TransactionEnd::Rollback).await, RETURNED);
    assert_eq!(counted(&database, "select count(*) from notes").await, "0");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_commit_runs_to_completion_when_its_future_is_dropped() {
    let database = notes_database().await;
    let runtime = open(database.endpoint()).await.unwrap();
    let lease = transaction_with_note(runtime.as_ref()).await;
    drop(lease.finish(TransactionEnd::Commit));
    eventually("the dropped commit completing", || async {
        counted(&database, "select count(*) from notes").await == "1"
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_only_transaction_refuses_a_write() {
    let database = notes_database().await;
    let runtime = open(database.endpoint()).await.unwrap();
    let lease = runtime.login_source().lease(Some(READ_ONLY)).await.unwrap();
    let refused = lease
        .execute_count(&statement(
            "insert into notes values (?)",
            [Value::Int64(1)],
        ))
        .await
        .unwrap_err();
    assert!(refused.to_string().contains("read-only"), "{refused}");
    assert_eq!(finished(lease, TransactionEnd::Rollback).await, RETURNED);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_commit_the_server_refuses_fails_and_discards_the_connection() {
    let database = database().await;
    database
        .query("create table notes (id bigint, constraint notes_unique unique (id) deferrable initially deferred)")
        .await;
    let runtime = open(database.endpoint().max_size(1)).await.unwrap();
    let lease = runtime.login_source().lease(Some(WRITABLE)).await.unwrap();
    lease
        .execute_count(&statement(
            "insert into notes values (?), (?)",
            [Value::Int64(1), Value::Int64(1)],
        ))
        .await
        .unwrap();
    let (refused, release) = refused_end(lease, TransactionEnd::Commit).await;
    assert_eq!(
        database_kind(&refused),
        Some(DatabaseErrorKind::UniqueViolation)
    );
    assert_eq!(release, invalidated(CleanupCode::Suspect));
    assert_eq!(counted(&database, "select count(*) from notes").await, "0");
    let replacement = runtime.login_source().lease(None).await.unwrap();
    let read = column(replacement.as_ref(), "select 1", [], NeutralType::Int32).await;
    assert_eq!(read.unwrap(), [Value::Int32(1)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_transaction_with_an_abandoned_statement_is_never_committed() {
    let database = notes_database().await;
    let runtime = open(database.endpoint()).await.unwrap();
    let lease = transaction_with_note(runtime.as_ref()).await;
    let abandoned = timeout(
        Duration::from_millis(100),
        lease.execute_rows(&statement("select pg_sleep(30)", [])),
    )
    .await;
    assert!(abandoned.is_err());
    let (refused, release) = refused_end(lease, TransactionEnd::Commit).await;
    assert!(refused.to_string().contains("abandoned"), "{refused}");
    assert_eq!(release, invalidated(CleanupCode::Suspect));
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
    let lease = runtime.login_source().lease(Some(READ_ONLY)).await.unwrap();
    let abandoned = timeout(
        Duration::from_millis(100),
        lease.execute_rows(&statement("select pg_sleep(30)", [])),
    )
    .await;
    assert!(abandoned.is_err());
    assert_eq!(
        finished(lease, TransactionEnd::Rollback).await,
        invalidated(CleanupCode::Suspect)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lease_released_inside_its_transaction_is_discarded() {
    let database = database().await;
    let runtime = open(database.endpoint()).await.unwrap();
    let lease = runtime.login_source().lease(Some(WRITABLE)).await.unwrap();
    assert_eq!(
        released(lease.release()).await,
        invalidated(CleanupCode::NotIdle)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_transaction_command_discards_the_connection() {
    let database = database().await;
    let runtime = open(database.endpoint().max_size(1)).await.unwrap();
    let lease = runtime.login_source().lease(Some(WRITABLE)).await.unwrap();
    database.terminate_sessions().await;
    let (_, release) = refused_end(lease, TransactionEnd::Rollback).await;
    assert_eq!(release, invalidated(CleanupCode::StateUnreadable));
    let replacement = runtime.login_source().lease(None).await.unwrap();
    let read = column(replacement.as_ref(), "select 1", [], NeutralType::Int32).await;
    assert_eq!(read.unwrap(), [Value::Int32(1)]);
}

#[test]
fn a_transaction_finished_after_its_pool_runtime_stopped_reports_a_failure() {
    let pool_runtime = tokio::runtime::Runtime::new().unwrap();
    let (database, lease) = pool_runtime.block_on(async {
        let database = database().await;
        let runtime = open(database.endpoint()).await.unwrap();
        let lease = runtime.login_source().lease(Some(WRITABLE)).await.unwrap();
        (database, lease)
    });
    pool_runtime.shutdown_background();
    let caller = tokio::runtime::Runtime::new().unwrap();
    let (refused, (disposition, _)) = caller.block_on(refused_end(lease, TransactionEnd::Commit));
    assert!(matches!(refused, PortError::Database(_)), "{refused:?}");
    assert_eq!(disposition, ConnectionReleaseDisposition::Invalidated);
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
