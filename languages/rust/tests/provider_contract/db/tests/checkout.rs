mod common;

use std::time::Duration;

use common::{
    RETURNED, WriterLeases, acquisition_reason, backend, database, ended, lease_on, open,
    open_within, refused_after, released,
};
use parallax_core::{ConnectionAcquisitionReason, Route};
use tokio::time::{advance, pause, resume, sleep, timeout};

#[tokio::test(flavor = "multi_thread")]
async fn a_returned_connection_serves_the_next_lease() {
    let database = database().await;
    let runtime = open(database.endpoint()).await.unwrap();
    let first = runtime.login_source().lease(None).await.unwrap();
    let session = backend(first.as_ref()).await;
    assert_eq!(released(first.release()).await, RETURNED);
    let second = runtime.login_source().lease(None).await.unwrap();
    assert_eq!(backend(second.as_ref()).await, session);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_caller_beyond_capacity_waits_for_a_returned_lease() {
    let database = database().await;
    let runtime = open(database.endpoint().max_size(2)).await.unwrap();
    let first = runtime.login_source().lease(None).await.unwrap();
    let second = runtime.login_source().lease(None).await.unwrap();
    let held = backend(first.as_ref()).await;
    let waiting = async {
        let third = runtime.login_source().lease(None).await.unwrap();
        backend(third.as_ref()).await
    };
    let returning = async {
        sleep(Duration::from_millis(200)).await;
        released(first.release()).await
    };
    let (third, released) = tokio::join!(waiting, returning);
    assert_eq!((released, third), (RETURNED, held));
    drop(second);
}

// One thread, so that the clock can stop once the connection is held. It then
// moves only from timer to timer while nothing else can run, so how long
// opening took spends none of the waiter's budget.
#[tokio::test]
async fn a_caller_that_waits_past_its_budget_times_out() {
    let budget = Duration::from_secs(10);
    let database = database().await;
    let runtime = open_within(database.endpoint().max_size(1), budget)
        .await
        .unwrap();
    let _held = runtime.login_source().lease(None).await.unwrap();
    pause();
    let refused = refused_after(budget, runtime.login_source().lease(None)).await;
    assert_eq!(
        acquisition_reason(&refused),
        Some(ConnectionAcquisitionReason::Timeout)
    );
    assert_eq!(
        refused.to_string(),
        "no connection was acquired: the acquisition budget was spent"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_full_queue_refuses_another_waiter_at_once() {
    let database = database().await;
    let runtime = open(database.endpoint().max_size(1).max_waiting(1))
        .await
        .unwrap();
    let _held = runtime.login_source().lease(None).await.unwrap();
    let source = runtime.login_source();
    let queued = source.lease(None);
    let refused = async {
        sleep(Duration::from_millis(100)).await;
        timeout(Duration::from_secs(1), runtime.login_source().lease(None)).await
    };
    tokio::select! {
        _ = queued => panic!("the queued caller acquired a held connection"),
        refused = refused => assert_eq!(
            refused.ok().and_then(Result::err).map(|error| error.to_string()).as_deref(),
            Some("no connection was acquired: the waiting queue is full")
        ),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_queue_of_zero_refuses_to_wait() {
    let database = database().await;
    let runtime = open(database.endpoint().max_size(1).max_waiting(0))
        .await
        .unwrap();
    let _held = runtime.login_source().lease(None).await.unwrap();
    let refused = timeout(Duration::from_secs(1), runtime.login_source().lease(None)).await;
    assert_eq!(
        refused
            .ok()
            .and_then(Result::err)
            .as_ref()
            .and_then(acquisition_reason),
        Some(ConnectionAcquisitionReason::QueueRejected)
    );
}

// One thread, so that the waiter is next polled with its capacity granted and
// its budget spent, and so that the clock can stop once the connection is held,
// which leaves only the test to spend that budget.
#[tokio::test]
async fn a_lease_granted_after_the_budget_is_spent_is_refused_as_a_timeout() {
    let budget = Duration::from_secs(10);
    let database = database().await;
    let runtime = open_within(database.endpoint().max_size(1), budget)
        .await
        .unwrap();
    let held = runtime.login_source().lease(None).await.unwrap();
    let session = backend(held.as_ref()).await;
    pause();
    let returning = async {
        sleep(budget / 3).await;
        let released = released(held.release()).await;
        advance(budget).await;
        released
    };
    let acquiring = lease_on(runtime.as_ref(), Route::Writer);
    let (late, released) = tokio::join!(acquiring, returning);
    // A stopped clock would run on to the next timer while the server answers.
    resume();
    // Only a connection that was granted has a release to report.
    assert_eq!(
        (ended(&late.err().unwrap()), released),
        (
            (
                Route::Writer,
                Some(ConnectionAcquisitionReason::Timeout),
                Some(RETURNED)
            ),
            RETURNED
        )
    );
    let next = runtime.login_source().lease(None).await.unwrap();
    assert_eq!(backend(next.as_ref()).await, session);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_closed_runtime_refuses_acquisition_and_closes_its_sessions() {
    let database = database().await;
    let runtime = open(database.endpoint().min_size(2)).await.unwrap();
    let held = runtime.login_source().lease(None).await.unwrap();
    runtime.close();
    let refused = runtime.login_source().lease(None).await.err();
    assert_eq!(
        (
            refused.as_ref().and_then(acquisition_reason),
            refused.as_ref().map(ToString::to_string),
            released(held.release()).await
        ),
        (
            Some(ConnectionAcquisitionReason::Closed),
            Some("no connection was acquired: the runtime is closed".to_owned()),
            RETURNED
        )
    );
    common::eventually("every session closing", || async {
        database.sessions().await == 0
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_closed_runtime_reports_closure_rather_than_a_full_queue() {
    let database = database().await;
    let runtime = open(database.endpoint().max_size(1).max_waiting(0))
        .await
        .unwrap();
    let _held = runtime.login_source().lease(None).await.unwrap();
    runtime.close();
    assert_eq!(
        runtime
            .login_source()
            .lease(None)
            .await
            .err()
            .as_ref()
            .and_then(acquisition_reason),
        Some(ConnectionAcquisitionReason::Closed)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_caller_waiting_when_the_runtime_closes_is_refused_as_closed() {
    let database = database().await;
    let runtime = open(database.endpoint().max_size(1)).await.unwrap();
    let _held = runtime.login_source().lease(None).await.unwrap();
    let closing = async {
        sleep(Duration::from_millis(100)).await;
        runtime.close();
    };
    let source = runtime.login_source();
    let (refused, ()) = tokio::join!(source.lease(None), closing);
    assert_eq!(
        refused.err().as_ref().and_then(acquisition_reason),
        Some(ConnectionAcquisitionReason::Closed)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn two_runtimes_over_one_endpoint_keep_separate_pools() {
    let database = database().await;
    let endpoint = database.endpoint().max_size(1).min_size(0);
    let first = open(endpoint.clone()).await.unwrap();
    let second = open(endpoint).await.unwrap();
    let from_first = first.login_source().lease(None).await.unwrap();
    let from_second = second.login_source().lease(None).await.unwrap();
    first.close();
    let source = second.login_source();
    let still_served = source.lease(None);
    drop(from_second);
    let still_served = still_served.await.unwrap();
    assert_ne!(
        backend(from_first.as_ref()).await,
        backend(still_served.as_ref()).await
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connection_made_while_the_runtime_closes_is_not_leased() {
    let database = database().await;
    let source = common::Delayed::new(database.password(), Duration::from_millis(300));
    let runtime = open(database.endpoint_with(source).min_size(0))
        .await
        .unwrap();
    let held = runtime.login_source().lease(None).await.unwrap();
    let closing = async {
        sleep(Duration::from_millis(100)).await;
        runtime.close();
    };
    let source = runtime.login_source();
    let (refused, ()) = tokio::join!(source.lease(None), closing);
    assert_eq!(
        refused.err().as_ref().and_then(acquisition_reason),
        Some(ConnectionAcquisitionReason::Closed)
    );
    drop(held);
    common::eventually("every session closing", || async {
        database.sessions().await == 0
    })
    .await;
}
