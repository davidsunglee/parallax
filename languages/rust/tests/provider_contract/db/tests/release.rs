mod common;

use std::time::Duration;

use common::{WriterLeases, backend, database, eventually, open, statement};
use parallax_core::{Invalidation, ReleaseOutcome};
use tokio::time::timeout;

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
        lease.release().await,
        ReleaseOutcome::Invalidated(Invalidation::Closed)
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
        lease.release().await,
        ReleaseOutcome::Invalidated(Invalidation::Suspect)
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
    let released = std::thread::spawn(move || lease.release())
        .join()
        .unwrap()
        .await;
    assert_eq!(released, ReleaseOutcome::Invalidated(Invalidation::Suspect));
    eventually("the abandoned statement stopping", || async {
        database.sessions().await == 0
    })
    .await;
}
