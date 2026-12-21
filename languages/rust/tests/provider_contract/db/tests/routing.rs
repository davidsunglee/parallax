mod common;

use std::error::Error;
use std::time::{Duration, Instant};

use common::{
    Counted, Delayed, acquisition_reason, database, eventually, lease_on, only, open, open_routes,
    open_routes_within, statement, told,
};
use parallax_core::{
    AccessMode, AcquisitionReason, FailedAcquisition, Invalidation, IsolationLevel, NeutralType,
    Password, PortConnection, PortError, ReadPolicy, ReleaseOutcome, Route, StartupError,
    StartupPhase, TransactionEnd, TxnMode, Value,
};
use parallax_fixture_db::{REFUSED_ROLE, TENANT_ROLE, TestDatabase};
use parallax_postgres::PostgresRole;

const ROUTES: [Route; 2] = [Route::Writer, Route::Reader];

const READING: TxnMode = TxnMode {
    access: AccessMode::ReadOnly,
    isolation: IsolationLevel::ReadCommitted,
};

/// What `lease`'s session names itself, and the role it runs as.
async fn session(lease: &dyn PortConnection) -> (String, String) {
    let identity = "select current_setting('application_name'), cast(current_user as text)";
    let rows = lease.execute_rows(&statement(identity, [])).await.unwrap();
    let text = |cell| match rows.row(0).value(cell, NeutralType::String) {
        Ok(Value::String(text)) => text,
        other => panic!("a session's name is text, not {other:?}"),
    };
    (text(0), text(1))
}

/// Waits until neither route holds a session.
async fn no_session_open(database: &TestDatabase) {
    eventually("every session closing", || async {
        database.sessions_on(Route::Writer).await + database.sessions_on(Route::Reader).await == 0
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_strict_policy_leases_its_own_route_under_the_login_and_a_role_alike() {
    let database = database().await;
    let runtime = open_routes(
        database.application_endpoint(),
        database.application_reader_endpoint(),
    )
    .await
    .unwrap();
    let role = PostgresRole::new(TENANT_ROLE).unwrap();
    let principal = runtime.principal_source(role.into()).unwrap();
    for route in ROUTES {
        for (source, role) in [
            (runtime.login_source(), parallax_fixture_db::DEFAULT_ROLE),
            (principal.clone(), TENANT_ROLE),
        ] {
            let on_route = (database.application_name(route), role.to_owned());
            let read = source.acquire(only(route), None).await.unwrap();
            assert_eq!(read.selection.route, route);
            assert_eq!(session(read.connection.as_ref()).await, on_route);
            assert_eq!(read.connection.release().await, ReleaseOutcome::Returned);

            let transaction = source.acquire(only(route), Some(READING)).await.unwrap();
            assert_eq!(transaction.selection.route, route);
            assert_eq!(session(transaction.connection.as_ref()).await, on_route);
            let ended = transaction.connection.finish(TransactionEnd::Commit).await;
            assert_eq!(ended.unwrap().await, ReleaseOutcome::Returned);
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn each_route_has_a_capacity_of_its_own() {
    let database = database().await;
    let runtime = open_routes_within(
        database.endpoint().max_size(1),
        database.reader_endpoint().max_size(1),
        Duration::from_millis(500),
    )
    .await
    .unwrap();
    for (held, other) in [
        (Route::Reader, Route::Writer),
        (Route::Writer, Route::Reader),
    ] {
        let _held = lease_on(runtime.as_ref(), held).await.unwrap();
        let busy = lease_on(runtime.as_ref(), held).await.err().unwrap();
        assert_eq!(
            (
                busy.selection.route,
                acquisition_reason(&busy.failure.error),
                busy.failure.release
            ),
            (held, Some(AcquisitionReason::Timeout), None)
        );
        lease_on(runtime.as_ref(), other).await.unwrap();
        runtime.acquire_for_reservation().await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reader_is_declared_with_the_levels_it_begins() {
    let database = database().await;
    let alone = open(database.endpoint()).await.unwrap();
    assert_eq!(alone.declared_routes().reader, None);
    let runtime = open_routes(database.endpoint(), database.reader_endpoint())
        .await
        .unwrap();
    let reader = runtime.declared_routes().reader.unwrap();
    assert_eq!(
        reader.read_only_isolation,
        [
            IsolationLevel::ReadCommitted,
            IsolationLevel::RepeatableRead
        ]
    );
    for isolation in reader.read_only_isolation {
        let mode = TxnMode {
            isolation: *isolation,
            ..READING
        };
        let source = runtime.login_source();
        let lease = source.acquire(ReadPolicy::ReaderOnly, Some(mode)).await;
        let lease = lease.unwrap().connection;
        let refused = lease
            .execute_count(&statement("create table written (id bigint)", []))
            .await;
        assert!(refused.unwrap_err().to_string().contains("read-only"));
        lease.finish(TransactionEnd::Rollback).await.unwrap().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn closing_a_runtime_closes_both_routes() {
    let database = database().await;
    let runtime = open_routes(database.endpoint(), database.reader_endpoint())
        .await
        .unwrap();
    runtime.close();
    for route in ROUTES {
        let refused = lease_on(runtime.as_ref(), route).await.err().unwrap();
        assert_eq!(
            (
                refused.selection.route,
                acquisition_reason(&refused.failure.error)
            ),
            (route, Some(AcquisitionReason::Closed))
        );
    }
    no_session_open(&database).await;
}

fn unready(refused: Option<PortError>) -> StartupError {
    match refused {
        Some(PortError::Startup(startup)) => startup,
        other => panic!("the open fails its readiness, not {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_writer_that_is_not_ready_ends_the_open_before_the_reader_is_asked() {
    let database = database().await;
    let reading = Counted::new(database.password());
    let refused = open_routes(
        database.endpoint_with(Password::new("wrong")).min_size(0),
        database.reader_endpoint_with(reading.clone()),
    )
    .await;
    let startup = unready(refused.err());
    assert_eq!(
        (startup.route(), startup.phase(), reading.asked()),
        (Route::Writer, StartupPhase::Acquire, 0)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reader_that_cannot_connect_ends_the_open_and_closes_the_writer() {
    let database = database().await;
    for (reader, reason) in [
        (
            database.unreachable_reader_endpoint(),
            AcquisitionReason::Unavailable,
        ),
        (
            database
                .reader_endpoint_with(Password::new("wrong"))
                .min_size(0),
            AcquisitionReason::AuthenticationRefused,
        ),
        (
            database.missing_database_endpoint().min_size(0),
            AcquisitionReason::PreparationFailed,
        ),
    ] {
        let started = Instant::now();
        let refused = open_routes(database.endpoint(), reader).await;
        assert!(started.elapsed() < Duration::from_secs(5), "{reason:?}");
        let startup = unready(refused.err());
        assert_eq!(
            (
                startup.route(),
                startup.phase(),
                acquisition_reason(startup.cause()),
                startup.release()
            ),
            (Route::Reader, StartupPhase::Acquire, Some(reason), None)
        );
        assert_eq!(
            startup.to_string(),
            "the database's reader did not become ready while acquiring a connection"
        );
        no_session_open(&database).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reader_that_authenticates_another_login_ends_the_open_untold() {
    let database = database().await;
    let reader = database.driver_managed_endpoint_on(Route::Reader);
    let refused = open_routes(database.endpoint(), reader).await;
    let startup = unready(refused.err());
    assert_eq!(
        (startup.route(), startup.phase(), startup.release()),
        (
            Route::Reader,
            StartupPhase::Probe,
            Some(ReleaseOutcome::Returned)
        )
    );
    let told = told(&startup);
    assert!(told.contains("another login than the writer"), "{told}");
    assert!(!told.contains("parallax_driver_managed"), "{told}");
    no_session_open(&database).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn both_routes_are_proved_within_one_budget() {
    let database = database().await;
    let budget = Duration::from_millis(1500);
    let slow = Delayed::new(database.password(), Duration::from_secs(1));
    let started = Instant::now();
    let refused = open_routes_within(
        database.endpoint_with(slow.clone()),
        database.reader_endpoint_with(slow),
        budget,
    )
    .await;
    let startup = unready(refused.err());
    assert_eq!(
        (startup.route(), acquisition_reason(startup.cause())),
        (Route::Reader, Some(AcquisitionReason::Timeout))
    );
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reader_s_unusable_options_are_refused_before_anything_connects() {
    let database = database().await;
    let writing = Counted::new(database.password());
    let refused = open_routes(
        database.endpoint_with(writing.clone()),
        database.reader_endpoint().max_size(0),
    )
    .await;
    assert!(matches!(refused.err(), Some(PortError::Configuration(_))));
    assert_eq!(writing.asked(), 0);
}

/// Where an acquisition failed, why, and what became of its connection.
fn ended(failed: &FailedAcquisition) -> (Route, Option<AcquisitionReason>, Option<ReleaseOutcome>) {
    (
        failed.selection.route,
        acquisition_reason(&failed.failure.error),
        failed.failure.release,
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_setup_reports_its_route_and_the_disposal_of_its_connection() {
    let database = database().await;
    let runtime = open_routes(
        database.application_endpoint(),
        database.application_reader_endpoint(),
    )
    .await
    .unwrap();
    let role = PostgresRole::new(REFUSED_ROLE).unwrap();
    let source = runtime.principal_source(role.into()).unwrap();
    for route in ROUTES {
        let refused = source.acquire(only(route), None).await.err().unwrap();
        assert_eq!(
            ended(&refused),
            (
                route,
                Some(AcquisitionReason::AuthorizationFailed),
                Some(ReleaseOutcome::Invalidated(Invalidation::Suspect))
            )
        );
        assert_eq!(
            refused.to_string(),
            format!(
                "on the {route}, no connection was acquired: \
                 the principal's database authorization could not be established"
            )
        );
        assert!(refused.source().is_none());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_role_taken_on_a_runtime_closed_meanwhile_is_disposed_of_with_its_session() {
    let database = database().await;
    let relay = database.relay().await;
    let endpoint = database.application_endpoint_through(&relay);
    let runtime = open(endpoint).await.unwrap();
    let role = PostgresRole::new(TENANT_ROLE).unwrap();
    let source = runtime.principal_source(role.into()).unwrap();
    relay.stall_at("set role");
    let closing = async {
        relay.stalled().await;
        runtime.close();
        relay.resume();
    };
    let acquiring = source.acquire(ReadPolicy::WriterOnly, None);
    let (refused, ()) = tokio::join!(acquiring, closing);
    assert_eq!(
        ended(&refused.err().unwrap()),
        (
            Route::Writer,
            Some(AcquisitionReason::Closed),
            Some(ReleaseOutcome::Invalidated(Invalidation::Suspect))
        )
    );
}

// One thread, so that the waiter is next polled with its capacity granted and
// its budget spent.
#[tokio::test]
async fn a_connection_granted_too_late_is_reported_as_returned() {
    let budget = Duration::from_millis(300);
    let database = database().await;
    let runtime = open_routes_within(
        database.endpoint(),
        database.reader_endpoint().max_size(1),
        budget,
    )
    .await
    .unwrap();
    let held = lease_on(runtime.as_ref(), Route::Reader).await.unwrap();
    let returning = async {
        tokio::time::sleep(budget / 3).await;
        held.release().await;
        std::thread::sleep(budget);
    };
    let acquiring = lease_on(runtime.as_ref(), Route::Reader);
    let (late, ()) = tokio::join!(acquiring, returning);
    assert_eq!(
        ended(&late.err().unwrap()),
        (
            Route::Reader,
            Some(AcquisitionReason::Timeout),
            Some(ReleaseOutcome::Returned)
        )
    );
}
