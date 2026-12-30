mod common;

use std::future::poll_fn;
use std::task::Poll;
use std::time::Duration;

use common::{
    RETURNED, WriterLeases, acquisition_reason, backend, column, database, eventually, invalidated,
    open, open_within, refused_after, released,
};
use parallax_core::{
    CleanupCode, ConnectionAcquisitionReason, NeutralType, PortConnection, PortError, Value,
};
use tokio::time::{pause, sleep, timeout};

#[tokio::test(flavor = "multi_thread")]
async fn the_reservation_connection_opens_on_first_use_beside_a_full_main_pool() {
    let database = database().await;
    let runtime = open(database.endpoint().max_size(1).min_size(1))
        .await
        .unwrap();
    eventually("the main pool's minimum", || async {
        database.sessions().await == 1
    })
    .await;
    let held = runtime.login_source().lease(None).await.unwrap();
    let reservation = timeout(Duration::from_secs(5), runtime.acquire_for_reservation())
        .await
        .unwrap()
        .unwrap();
    assert_ne!(
        backend(reservation.as_ref()).await,
        backend(held.as_ref()).await
    );
    assert_eq!(database.sessions().await, 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reservation_statement_commits_on_its_own() {
    let database = database().await;
    database
        .query("create sequence public.badge_seq as bigint")
        .await;
    let runtime = open(database.endpoint()).await.unwrap();
    let reservation = runtime.acquire_for_reservation().await.unwrap();
    let first = column(
        reservation.as_ref(),
        "select nextval('public.badge_seq')",
        [],
        NeutralType::Int64,
    )
    .await
    .unwrap();
    assert_eq!(first, [Value::Int64(1)]);
    assert_eq!(
        database
            .query("select last_value, is_called from public.badge_seq")
            .await,
        [[Some("1".to_owned()), Some("t".to_owned())]]
    );
    assert_eq!(released(reservation.release()).await, RETURNED);
}

#[tokio::test(flavor = "multi_thread")]
async fn reservations_take_turns_on_one_connection() {
    let database = database().await;
    let runtime = open(database.endpoint()).await.unwrap();
    let first = runtime.acquire_for_reservation().await.unwrap();
    let session = backend(first.as_ref()).await;
    let waiting = async {
        let second = runtime.acquire_for_reservation().await.unwrap();
        backend(second.as_ref()).await
    };
    let returning = async {
        sleep(Duration::from_millis(200)).await;
        released(first.release()).await
    };
    let (second, released) = tokio::join!(waiting, returning);
    assert_eq!((released, second), (RETURNED, session));
}

// One thread, so that the clock can stop once the reservation is held. How long
// its connection and the runtime's took to open then spends none of the waiter's
// budget.
#[tokio::test]
async fn a_reservation_waiting_past_its_budget_times_out() {
    let budget = Duration::from_secs(10);
    let database = database().await;
    let runtime = open_within(database.endpoint(), budget).await.unwrap();
    let _held = runtime.acquire_for_reservation().await.unwrap();
    pause();
    let refused = refused_after(budget, runtime.acquire_for_reservation()).await;
    assert_eq!(
        acquisition_reason(&refused),
        Some(ConnectionAcquisitionReason::Timeout)
    );
}

/// Sets the reservation session's statement timeout to `milliseconds`, in
/// place of what the budget left.
async fn statement_timeout(lease: &dyn PortConnection, milliseconds: &str) {
    column(
        lease,
        "select set_config('statement_timeout', $1, false)",
        [Value::String(milliseconds.to_owned())],
        NeutralType::String,
    )
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reservation_statement_outrunning_its_budget_fails_and_is_abandoned() {
    let database = database().await;
    let runtime = open_within(database.endpoint(), Duration::from_millis(500))
        .await
        .unwrap();
    let reservation = runtime.acquire_for_reservation().await.unwrap();
    statement_timeout(reservation.as_ref(), "0").await;
    let refused = column(
        reservation.as_ref(),
        "select pg_sleep(5)",
        [],
        NeutralType::String,
    )
    .await
    .err();
    assert_eq!(
        refused.as_ref().and_then(acquisition_reason),
        Some(ConnectionAcquisitionReason::Timeout)
    );
    assert_eq!(
        released(reservation.release()).await,
        invalidated(CleanupCode::Suspect)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reservation_statement_cancelled_inside_its_budget_reports_the_cancellation() {
    let database = database().await;
    let runtime = open_within(database.endpoint(), Duration::from_secs(10))
        .await
        .unwrap();
    let reservation = runtime.acquire_for_reservation().await.unwrap();
    let Value::Int32(pid) = backend(reservation.as_ref()).await else {
        panic!("a backend pid is an integer");
    };
    let sleeping = column(
        reservation.as_ref(),
        "select pg_sleep(10)",
        [],
        NeutralType::String,
    );
    let cancelling = async {
        eventually("the reservation sleeping in Postgres", || async {
            database
                .query(&format!(
                    "select pg_cancel_backend(pid) from pg_stat_activity \
                     where pid = {pid} and wait_event = 'PgSleep'"
                ))
                .await
                .first()
                .is_some_and(|row| row[0].as_deref() == Some("t"))
        })
        .await;
    };
    let (refused, ()) = tokio::join!(sleeping, cancelling);
    let Some(PortError::Database(error)) = refused.err() else {
        panic!("the cancellation is the server's failure");
    };
    assert_eq!(
        (error.native_code(), released(reservation.release()).await),
        (Some("57014"), RETURNED)
    );
}

// Keep the connection driver from finishing setup within the first poll.
#[tokio::test]
async fn a_reservation_connection_still_in_setup_when_the_runtime_closes_is_refused() {
    let database = database().await;
    let runtime = open(database.endpoint()).await.unwrap();
    let warm = runtime.acquire_for_reservation().await.unwrap();
    assert_eq!(released(warm.release()).await, RETURNED);
    let mut acquiring = runtime.acquire_for_reservation();
    let first = poll_fn(|context| Poll::Ready(acquiring.as_mut().poll(context).is_ready())).await;
    assert!(!first, "the session setup awaits the server");
    runtime.close();
    let refused = acquiring.await.err();
    assert_eq!(
        refused.as_ref().and_then(acquisition_reason),
        Some(ConnectionAcquisitionReason::Closed)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_session_carries_what_is_left_of_the_budget_as_its_statement_timeout() {
    let database = database().await;
    let runtime = open_within(database.endpoint(), Duration::from_secs(4))
        .await
        .unwrap();
    let reservation = runtime.acquire_for_reservation().await.unwrap();
    let setting = column(
        reservation.as_ref(),
        "select cast(current_setting('statement_timeout') as text)",
        [],
        NeutralType::String,
    )
    .await
    .unwrap();
    let Value::String(setting) = &setting[0] else {
        panic!("the setting is text");
    };
    let milliseconds: u64 = setting.trim_end_matches("ms").parse().unwrap_or_else(|_| {
        // Postgres shows a whole number of seconds in seconds.
        setting.trim_end_matches('s').parse::<u64>().unwrap() * 1000
    });
    assert!((1..=4000).contains(&milliseconds), "{setting}");
    let main = runtime.login_source().lease(None).await.unwrap();
    let unbounded = column(
        main.as_ref(),
        "select cast(current_setting('statement_timeout') as text)",
        [],
        NeutralType::String,
    )
    .await
    .unwrap();
    assert_eq!(unbounded, [Value::String("0".to_owned())]);
}

#[tokio::test(flavor = "multi_thread")]
async fn closing_the_runtime_closes_its_idle_reservation_connection() {
    let database = database().await;
    let runtime = open(database.endpoint().min_size(0)).await.unwrap();
    let reservation = runtime.acquire_for_reservation().await.unwrap();
    backend(reservation.as_ref()).await;
    assert_eq!(released(reservation.release()).await, RETURNED);
    assert_eq!(database.sessions().await, 2);
    runtime.close();
    eventually("every session closing", || async {
        database.sessions().await == 0
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_thread_running_no_timers_or_sockets_can_acquire_and_reserve() {
    let database = database().await;
    let runtime = open(database.endpoint()).await.unwrap();
    let bare = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let sessions = tokio::task::spawn_blocking(move || {
        bare.block_on(async {
            let main = runtime.login_source().lease(None).await.unwrap();
            let reservation = runtime.acquire_for_reservation().await.unwrap();
            (
                backend(main.as_ref()).await,
                backend(reservation.as_ref()).await,
            )
        })
    })
    .await
    .unwrap();
    assert_ne!(sessions.0, sessions.1);
}
