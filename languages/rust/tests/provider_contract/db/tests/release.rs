mod common;

use std::time::Duration;

use common::{
    Reports, WriterLeases, backend, database, eventually, invalidated, met, open, open_reporting,
    refused_end, released, statement,
};
use parallax_core::{
    AccessMode, CleanupCode, CleanupOccasion, DatabasePort, IsolationLevel, ResourceReport,
    TransactionEnd, TransactionMode,
};
use parallax_fixture_db::{TENANT_ROLE, TcpRelay, TestDatabase};
use parallax_postgres::{PostgresAdapter, PostgresRole};
use tokio::time::timeout;

const WRITABLE: TransactionMode = TransactionMode {
    access: AccessMode::ReadWrite,
    isolation: IsolationLevel::ReadCommitted,
};

/// A budget no test waits out.
const AMPLE: Duration = Duration::from_secs(60);
/// A budget a test waits out.
const SHORT: Duration = Duration::from_secs(1);

#[tokio::test(flavor = "multi_thread")]
async fn a_lease_whose_session_ended_is_invalidated_as_closed() {
    let database = database().await;
    let runtime = open(database.endpoint().max_size(1)).await.unwrap();
    let lease = runtime.login_source().lease(None).await.unwrap();
    let ended = backend(lease.as_ref()).await;
    database.terminate_sessions().await;
    let failure = lease.execute_rows(&statement("select 1", [])).await;
    assert!(failure.is_err());
    assert_eq!(
        released(lease.release()).await,
        invalidated(CleanupCode::StateUnreadable)
    );
    let replacement = runtime.login_source().lease(None).await.unwrap();
    assert_ne!(backend(replacement.as_ref()).await, ended);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lease_with_an_abandoned_statement_is_invalidated_as_suspect() {
    let database = database().await;
    let runtime = open(database.endpoint().max_size(1)).await.unwrap();
    let lease = runtime.login_source().lease(None).await.unwrap();
    let suspect = backend(lease.as_ref()).await;
    let abandoned = timeout(
        Duration::from_millis(100),
        lease.execute_rows(&statement("select pg_sleep(30)", [])),
    )
    .await;
    assert!(abandoned.is_err());
    assert_eq!(
        released(lease.release()).await,
        invalidated(CleanupCode::Suspect)
    );
    let replacement = runtime.login_source().lease(None).await.unwrap();
    assert_ne!(backend(replacement.as_ref()).await, suspect);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dropped_lease_takes_the_release_path() {
    let database = database().await;
    let runtime = open(database.endpoint().max_size(1).min_size(0))
        .await
        .unwrap();
    let lease = runtime.login_source().lease(None).await.unwrap();
    let abandoned = timeout(
        Duration::from_millis(100),
        lease.execute_rows(&statement("select pg_sleep(30)", [])),
    )
    .await;
    assert!(abandoned.is_err());
    drop(lease);
    eventually("the suspect session closing", || async {
        database.sessions().await == 0
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lease_released_off_the_runtime_still_stops_its_abandoned_statement() {
    let database = database().await;
    let runtime = open(database.endpoint().max_size(1).min_size(0))
        .await
        .unwrap();
    let lease = runtime.login_source().lease(None).await.unwrap();
    let abandoned = timeout(
        Duration::from_millis(100),
        lease.execute_rows(&statement("select pg_sleep(30)", [])),
    )
    .await;
    assert!(abandoned.is_err());
    let release = std::thread::spawn(move || lease.release()).join().unwrap();
    assert_eq!(released(release).await, invalidated(CleanupCode::Suspect));
    eventually("the abandoned statement stopping", || async {
        database.sessions().await == 0
    })
    .await;
}

/// A runtime of one connection through `relay`, and the reports it makes.
async fn reporting(
    database: &TestDatabase,
    relay: &TcpRelay,
    budget: Duration,
) -> (Box<dyn DatabasePort>, Reports) {
    let endpoint = database.application_endpoint_through(relay).max_size(1);
    let reports = Reports::default();
    let adapter = PostgresAdapter::builder(endpoint);
    let runtime = open_reporting(adapter, budget, reports.sink())
        .await
        .unwrap();
    (runtime, reports)
}

fn in_operation(code: CleanupCode) -> ResourceReport {
    met(CleanupOccasion::Operation, code)
}

#[tokio::test(flavor = "multi_thread")]
async fn only_a_release_nobody_awaits_reports_what_it_met_and_only_where_it_met_something() {
    let database = database().await;
    let relay = database.relay().await;
    let (runtime, reports) = reporting(&database, &relay, AMPLE).await;
    let source = runtime.login_source();

    drop(source.lease(None).await.unwrap().release());
    drop(source.lease(None).await.unwrap());
    let awaited = source.lease(Some(WRITABLE)).await.unwrap();
    assert_eq!(
        released(awaited.release()).await,
        invalidated(CleanupCode::NotIdle)
    );
    assert_eq!(reports.made(), []);

    drop(source.lease(Some(WRITABLE)).await.unwrap().release());
    assert_eq!(reports.made(), [in_operation(CleanupCode::NotIdle)]);
    drop(source.lease(Some(WRITABLE)).await.unwrap());
    assert_eq!(reports.made(), [in_operation(CleanupCode::NotIdle); 2]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_role_whose_reset_fails_after_its_release_was_dropped_is_reported_once_it_has() {
    let database = database().await;
    let relay = database.relay().await;
    let (runtime, reports) = reporting(&database, &relay, SHORT).await;
    let role = PostgresRole::new(TENANT_ROLE).unwrap();
    let source = runtime.principal_source(role.into()).unwrap();
    for transaction in [None, Some(WRITABLE)] {
        let before = reports.made().len();
        let lease = source.lease(transaction).await.unwrap();
        relay.stall_at("reset role");
        match transaction {
            None => drop(lease.release()),
            Some(_) => drop(lease.finish(TransactionEnd::Commit)),
        }
        relay.stalled().await;
        assert_eq!(reports.made().len(), before);
        eventually("the stalled reset's report", || async {
            reports.made().len() > before
        })
        .await;
        relay.resume();
    }
    let unrestored = in_operation(CleanupCode::AuthorizationRestoreFailed);
    assert_eq!(reports.made(), [unrestored; 2]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_ending_reports_its_release_only_where_nobody_awaits_that() {
    let database = database().await;
    let relay = database.relay().await;
    let (runtime, reports) = reporting(&database, &relay, AMPLE).await;
    let lost = || async {
        let lease = runtime.login_source().lease(Some(WRITABLE)).await.unwrap();
        database.terminate_sessions().await;
        lease
    };
    let (_, release) = refused_end(lost().await, TransactionEnd::Commit).await;
    assert_eq!(release, invalidated(CleanupCode::StateUnreadable));
    assert_eq!(reports.made(), []);

    let ended = lost().await.finish(TransactionEnd::Commit).await;
    assert!(ended.result.is_err());
    drop(ended);
    assert_eq!(reports.made(), [in_operation(CleanupCode::StateUnreadable)]);

    drop(lost().await.finish(TransactionEnd::Rollback));
    eventually("the dropped rollback's report", || async {
        reports.made() == [in_operation(CleanupCode::StateUnreadable); 2]
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_acquisition_dropped_during_its_set_up_reports_its_release() {
    let database = database().await;
    let relay = database.relay().await;
    let (runtime, reports) = reporting(&database, &relay, AMPLE).await;
    relay.stall_at("start transaction");
    let source = runtime.login_source();
    tokio::select! {
        _ = source.lease(Some(WRITABLE)) => panic!("the transaction's opening is stalled"),
        () = relay.stalled() => {}
    }
    assert_eq!(reports.made(), [in_operation(CleanupCode::Suspect)]);
    relay.resume();
}
