mod common;

use std::time::Duration;

use common::{
    Counted, RETURNED, WriterLeases, acquisition_reason, backend, database, eventually, open,
    released,
};
use parallax_core::ConnectionAcquisitionReason;

#[tokio::test(flavor = "multi_thread")]
async fn upkeep_opens_the_minimum() {
    let database = database().await;
    let _runtime = open(database.endpoint().min_size(3)).await.unwrap();
    eventually("the minimum opening", || async {
        database.sessions().await == 3
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn idle_connections_beyond_the_minimum_close_after_the_idle_timeout() {
    let database = database().await;
    let runtime = open(
        database
            .endpoint()
            .min_size(1)
            .idle_timeout(Duration::from_millis(200)),
    )
    .await
    .unwrap();
    let leases = [
        runtime.login_source().lease(None).await.unwrap(),
        runtime.login_source().lease(None).await.unwrap(),
        runtime.login_source().lease(None).await.unwrap(),
    ];
    assert_eq!(database.sessions().await, 3);
    drop(leases);
    eventually("the surplus closing", || async {
        database.sessions().await == 1
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connection_past_its_lifetime_is_replaced() {
    let database = database().await;
    let source = Counted::new(database.password());
    let runtime = open(
        database
            .endpoint_with(source.clone())
            .max_size(1)
            .max_lifetime(Duration::from_millis(300)),
    )
    .await
    .unwrap();
    let first = runtime.login_source().lease(None).await.unwrap();
    let retired = backend(first.as_ref()).await;
    drop(first);
    tokio::time::sleep(Duration::from_millis(600)).await;
    let replacement = runtime.login_source().lease(None).await.unwrap();
    assert_ne!(backend(replacement.as_ref()).await, retired);
    assert!(source.asked() >= 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_ended_while_idle_is_replaced_at_acquisition() {
    let database = database().await;
    let runtime = open(database.endpoint().max_size(1)).await.unwrap();
    let first = runtime.login_source().lease(None).await.unwrap();
    let ended = backend(first.as_ref()).await;
    drop(first);
    assert_eq!(database.terminate_sessions().await, 1);
    eventually("the session ending", || async {
        database.sessions().await == 0
    })
    .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let replacement = runtime.login_source().lease(None).await.unwrap();
    assert_ne!(backend(replacement.as_ref()).await, ended);
    assert_eq!(released(replacement.release()).await, RETURNED);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_credential_refused_after_readiness_is_reported_at_acquisition() {
    let database = database().await;
    let source = Counted::new(database.password());
    let runtime = open(database.endpoint_with(source.clone()).max_size(1))
        .await
        .unwrap();
    source.refuse();
    database.terminate_sessions().await;
    eventually("upkeep asking for a replacement credential", || async {
        source.asked() >= 2
    })
    .await;
    let refused = runtime.login_source().lease(None).await.err();
    assert_eq!(
        refused.as_ref().and_then(acquisition_reason),
        Some(ConnectionAcquisitionReason::CredentialsRefused)
    );
}
