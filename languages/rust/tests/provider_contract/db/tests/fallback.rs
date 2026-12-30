mod common;

use std::future::poll_fn;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::Poll;
use std::time::{Duration, Instant};

use common::{
    Acquired, Counted, ON_THE_READER, RETURNED, Reports, database, ended, ended_on_the_reader,
    finished, invalidated, lease_on, lose_stalled_reader, met, moved_for, open_reporting, released,
    served, session,
};
use parallax_core::{
    AccessMode, CleanupCode, CleanupOccasion, ConnectionAcquisitionReason, ConnectionSource,
    DatabasePort, FallbackReason, IsolationLevel, Password, PortConnection, ReadPolicy, Route,
    RouteSelection, RoutedConnection, TransactionEnd, TransactionMode, TransactionOpening,
};
use parallax_fixture_db::{DEFAULT_ROLE, REFUSED_ROLE, TENANT_ROLE, TcpRelay, TestDatabase};
use parallax_postgres::{PostgresAdapter, PostgresEndpoint, PostgresRole};

const READING: TransactionMode = TransactionMode {
    access: AccessMode::ReadOnly,
    isolation: IsolationLevel::RepeatableRead,
};

/// A budget no test waits out.
const AMPLE: Duration = Duration::from_secs(60);
/// A budget a test waits out half or the whole of.
const SHORT: Duration = Duration::from_secs(2);

/// A runtime whose reader is reached through a relay and connects on demand.
struct Relayed {
    database: TestDatabase,
    relay: TcpRelay,
    /// Asked for the reader's password once for each connection dialed.
    reading: Counted,
    reports: Reports,
    runtime: Box<dyn DatabasePort>,
}

/// The runtime of `reader` and `writer`, changes to the endpoints it has by
/// default.
async fn relayed_with(
    budget: Duration,
    writer: impl FnOnce(PostgresEndpoint) -> PostgresEndpoint,
    reader: impl FnOnce(PostgresEndpoint) -> PostgresEndpoint,
) -> Relayed {
    let database = database().await;
    let relay = database.relay().await;
    let reading = Counted::new(database.password());
    let endpoint = database.application_reader_endpoint_through(&relay, reading.clone());
    let adapter = PostgresAdapter::builder(writer(database.application_endpoint()))
        .reader(reader(endpoint.min_size(0)));
    let reports = Reports::default();
    let runtime = open_reporting(adapter, budget, reports.sink())
        .await
        .unwrap();
    Relayed {
        database,
        relay,
        reading,
        reports,
        runtime,
    }
}

async fn relayed(budget: Duration) -> Relayed {
    relayed_with(budget, |writer| writer, |reader| reader).await
}

impl Relayed {
    fn login(&self) -> Arc<dyn ConnectionSource> {
        self.runtime.login_source()
    }

    fn tenant(&self) -> Arc<dyn ConnectionSource> {
        let role = PostgresRole::new(TENANT_ROLE).unwrap();
        self.runtime.principal_source(role.into()).unwrap()
    }

    async fn prefer_reader(&self) -> Acquired {
        self.login()
            .acquire(ReadPolicy::ReaderPreferred, None)
            .await
    }

    /// The reader's only open connection, so that every other lease on it
    /// dials.
    async fn hold_reader(&self) -> Box<dyn PortConnection> {
        lease_on(self.runtime.as_ref(), Route::Reader)
            .await
            .unwrap()
    }

    /// Lets no connection reach the reader and has one acquisition find out.
    async fn lose_reader(&self) {
        self.relay.refuse();
        let refused = lease_on(self.runtime.as_ref(), Route::Reader).await.err();
        assert_eq!(
            ended(&refused.unwrap()),
            (
                Route::Reader,
                Some(ConnectionAcquisitionReason::Unavailable),
                None
            )
        );
    }

    /// Holds a new connection to the reader at the first bytes it sends.
    fn stall_dials(&self) {
        self.relay.resume();
        self.relay.stall_at("user");
    }

    async fn lose_stalled_session(&self) {
        lose_stalled_reader(&self.database, &self.relay).await;
    }
}

/// Asserts that preferred acquisitions of the login and of a role, alone and
/// with a transaction, are each served as `selection` says.
async fn assert_served(routed: &Relayed, selection: RouteSelection) {
    let sessions = routed.database.application_name(selection.route);
    for (source, role) in [
        (routed.login(), DEFAULT_ROLE),
        (routed.tenant(), TENANT_ROLE),
    ] {
        for transaction in [None, Some(READING)] {
            let acquired = source.acquire(ReadPolicy::ReaderPreferred, transaction.map(Into::into));
            let expected = (selection, (sessions.clone(), role.to_owned()));
            assert_eq!(served(acquired.await).await, expected, "{transaction:?}");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_preferred_acquisition_runs_on_a_healthy_reader() {
    let routed = relayed(AMPLE).await;
    assert_served(&routed, ON_THE_READER).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_preferred_acquisition_tries_an_unavailable_reader_and_moves_to_the_writer() {
    let routed = relayed(AMPLE).await;
    let _held = routed.hold_reader().await;
    routed.relay.refuse();
    let dialed = routed.reading.asked();
    assert_served(&routed, moved_for(FallbackReason::Unavailable)).await;
    assert_eq!(
        routed.reading.asked(),
        dialed + 4,
        "no outage keeps a later acquisition from the reader"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_busy_reader_fails_a_preferred_acquisition_after_half_the_budget() {
    let routed = relayed_with(SHORT, |writer| writer, |reader| reader.max_size(1)).await;
    let _held = routed.hold_reader().await;
    let started = Instant::now();
    let refused = routed.prefer_reader().await;
    let waited = started.elapsed();
    assert_eq!(
        ended_on_the_reader(refused),
        Some(ConnectionAcquisitionReason::Timeout)
    );
    assert!(waited >= SHORT / 2 && waited < SHORT, "{waited:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reader_that_refuses_the_work_keeps_it_from_the_writer() {
    let routed = relayed_with(
        AMPLE,
        |writer| writer,
        |reader| reader.max_size(2).max_waiting(0),
    )
    .await;
    let held = routed.hold_reader().await;

    routed.reading.offer(Password::new("wrong"));
    assert_eq!(
        ended_on_the_reader(routed.prefer_reader().await),
        Some(ConnectionAcquisitionReason::AuthenticationRefused)
    );
    routed.reading.refuse();
    assert_eq!(
        ended_on_the_reader(routed.prefer_reader().await),
        Some(ConnectionAcquisitionReason::CredentialsRefused)
    );
    routed.reading.offer(routed.database.password());

    let refused = PostgresRole::new(REFUSED_ROLE).unwrap();
    let source = routed.runtime.principal_source(refused.into()).unwrap();
    let denied = source.acquire(ReadPolicy::ReaderPreferred, None).await;
    assert_eq!(
        ended_on_the_reader(denied),
        Some(ConnectionAcquisitionReason::AuthorizationFailed)
    );

    let _also_held = routed.hold_reader().await;
    assert_eq!(
        ended_on_the_reader(routed.prefer_reader().await),
        Some(ConnectionAcquisitionReason::QueueRejected)
    );
    drop(held);

    routed.runtime.close();
    assert_eq!(
        ended_on_the_reader(routed.prefer_reader().await),
        Some(ConnectionAcquisitionReason::Closed)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dial_unanswered_within_the_reader_s_half_moves_only_in_a_known_outage() {
    let routed = relayed(SHORT).await;
    let _held = routed.hold_reader().await;
    routed.stall_dials();
    assert_eq!(
        ended_on_the_reader(routed.prefer_reader().await),
        Some(ConnectionAcquisitionReason::Timeout)
    );

    routed.lose_reader().await;
    routed.stall_dials();
    let started = Instant::now();
    let (selection, _) = served(routed.prefer_reader().await).await;
    let waited = started.elapsed();
    assert_eq!(selection, moved_for(FallbackReason::Unavailable));
    assert!(waited >= SHORT / 2 && waited < SHORT, "{waited:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn both_routes_spend_one_budget() {
    let routed = relayed_with(SHORT, |writer| writer.max_size(1), |reader| reader).await;
    let _reading = routed.hold_reader().await;
    let _writing = lease_on(routed.runtime.as_ref(), Route::Writer)
        .await
        .unwrap();
    routed.lose_reader().await;
    routed.stall_dials();
    let started = Instant::now();
    let failed = routed.prefer_reader().await.err().unwrap();
    let waited = started.elapsed();
    assert_eq!(failed.selection, moved_for(FallbackReason::Unavailable));
    assert_eq!(
        ended(&failed),
        (
            Route::Writer,
            Some(ConnectionAcquisitionReason::Timeout),
            None
        )
    );
    assert_eq!(
        failed.to_string(),
        "on the writer after the reader was unavailable, \
         no connection was acquired: the acquisition budget was spent"
    );
    assert!(waited >= SHORT && waited < SHORT * 3 / 2, "{waited:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn one_preferred_acquisition_at_a_time_tries_a_reader_known_to_be_unavailable() {
    let routed = relayed(AMPLE).await;
    let held = routed.hold_reader().await;
    routed.lose_reader().await;
    routed.stall_dials();
    let dialed = routed.reading.asked();
    let others = async {
        routed.relay.stalled().await;
        for _ in 0..2 {
            let (selection, _) = served(routed.prefer_reader().await).await;
            assert_eq!(selection, moved_for(FallbackReason::Unavailable));
        }
        // A connection the reader has back serves without that place.
        assert_eq!(released(held.release()).await, RETURNED);
        let reused = routed.prefer_reader().await.unwrap();
        assert_eq!(reused.selection, ON_THE_READER);
        assert_eq!(routed.reading.asked(), dialed + 1);
    };
    let trying = routed.prefer_reader();
    tokio::pin!(trying);
    tokio::select! {
        _ = &mut trying => panic!("the dial stalls while the others move on"),
        () = others => {}
    }
    routed.relay.resume();
    assert_eq!(served(trying.await).await.0, ON_THE_READER);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_preferred_acquisition_dropped_as_it_tries_the_reader_leaves_its_place() {
    let routed = relayed(AMPLE).await;
    let _held = routed.hold_reader().await;
    routed.lose_reader().await;
    routed.stall_dials();
    tokio::select! {
        _ = routed.prefer_reader() => panic!("the dial stalls"),
        () = routed.relay.stalled() => {}
    }
    routed.relay.resume();
    assert_eq!(served(routed.prefer_reader().await).await.0, ON_THE_READER);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_runtime_closed_in_a_reader_s_outage_ends_preferred_acquisitions_on_the_reader() {
    let routed = relayed(SHORT).await;
    let _held = routed.hold_reader().await;
    routed.lose_reader().await;
    routed.stall_dials();
    let trying = routed.prefer_reader();
    tokio::pin!(trying);
    tokio::select! {
        _ = &mut trying => panic!("the dial stalls"),
        () = routed.relay.stalled() => {}
    }
    routed.runtime.close();
    assert_eq!(
        ended_on_the_reader(routed.prefer_reader().await),
        Some(ConnectionAcquisitionReason::Closed)
    );
    assert_eq!(
        ended_on_the_reader(trying.await),
        Some(ConnectionAcquisitionReason::Closed)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_strict_reader_waits_its_whole_budget_beside_the_one_that_tries_it() {
    let routed = relayed(SHORT).await;
    let _held = routed.hold_reader().await;
    routed.lose_reader().await;
    routed.stall_dials();
    let strict = async {
        let started = Instant::now();
        let refused = lease_on(routed.runtime.as_ref(), Route::Reader).await;
        (ended(&refused.err().unwrap()), started.elapsed())
    };
    let (preferred, (refused, waited)) = tokio::join!(routed.prefer_reader(), strict);
    let selection = served(preferred).await.0;
    assert_eq!(selection, moved_for(FallbackReason::Unavailable));
    assert_eq!(
        refused,
        (
            Route::Reader,
            Some(ConnectionAcquisitionReason::Unavailable),
            None
        )
    );
    assert!(waited >= SHORT, "{waited:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reader_with_an_idle_connection_serves_through_an_outage_and_ends_it() {
    let routed = relayed(SHORT).await;
    let held = routed.hold_reader().await;
    routed.lose_reader().await;
    assert_eq!(released(held.release()).await, RETURNED);
    let reused = routed.prefer_reader().await.unwrap();
    assert_eq!(reused.selection, ON_THE_READER);

    // With the outage off the record, a reader that gives nothing is busy.
    routed.stall_dials();
    assert_eq!(
        ended_on_the_reader(routed.prefer_reader().await),
        Some(ConnectionAcquisitionReason::Timeout)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_set_up_past_the_reader_s_half_is_a_timeout_though_an_outage_is_on_record() {
    let routed = relayed(SHORT).await;
    let source = routed.tenant();
    routed.relay.stall_at("set role");
    let losing = async {
        routed.relay.stalled().await;
        routed.relay.refuse();
        let refused = lease_on(routed.runtime.as_ref(), Route::Reader).await;
        assert_eq!(
            ended(&refused.err().unwrap()).1,
            Some(ConnectionAcquisitionReason::Unavailable)
        );
    };
    let acquiring = source.acquire(ReadPolicy::ReaderPreferred, None);
    let (refused, ()) = tokio::join!(acquiring, losing);
    assert_eq!(
        ended_on_the_reader(refused),
        Some(ConnectionAcquisitionReason::Timeout)
    );
}

// One thread, so that the transaction's opening is read only where the test
// awaits.
#[tokio::test]
async fn a_transaction_opened_past_the_reader_s_half_is_a_timeout() {
    let routed = relayed(SHORT).await;
    let source = routed.login();
    let mut acquiring = source.acquire(ReadPolicy::ReaderPreferred, Some(READING.into()));
    let first = poll_fn(|context| Poll::Ready(acquiring.as_mut().poll(context).is_ready())).await;
    assert!(!first, "the transaction awaits the server");
    tokio::time::sleep(SHORT / 2).await;
    let failed = acquiring.await.err().unwrap();
    assert_eq!(failed.selection, ON_THE_READER);
    assert_eq!(
        ended(&failed),
        (
            Route::Reader,
            Some(ConnectionAcquisitionReason::Timeout),
            Some(invalidated(CleanupCode::NotIdle))
        )
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reader_lost_at_the_first_set_up_command_moves_the_acquisition_with_its_role() {
    let routed = relayed(AMPLE).await;
    let writer = routed.database.application_name(Route::Writer);
    for (source, role, transaction, first) in [
        (
            routed.login(),
            DEFAULT_ROLE,
            Some(READING),
            "start transaction",
        ),
        (routed.tenant(), TENANT_ROLE, None, "set role"),
        (routed.tenant(), TENANT_ROLE, Some(READING), "set role"),
    ] {
        routed.relay.stall_at(first);
        let acquiring = source.acquire(ReadPolicy::ReaderPreferred, transaction.map(Into::into));
        let (acquired, ()) = tokio::join!(acquiring, routed.lose_stalled_session());
        let RoutedConnection {
            connection,
            selection,
        } = acquired.unwrap();
        assert_eq!(selection, moved_for(FallbackReason::ConnectionLost));
        let on_the_writer = (writer.clone(), role.to_owned());
        assert_eq!(session(connection.as_ref()).await, on_the_writer);
        let release = match transaction {
            Some(_) => finished(connection, TransactionEnd::Commit).await,
            None => released(connection.release()).await,
        };
        assert_eq!(release, RETURNED);
    }
    let left = met(CleanupOccasion::Operation, CleanupCode::StateUnreadable);
    assert_eq!(routed.reports.made(), [left; 3]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_checkout_is_told_on_each_route_before_the_transaction_begins_there() {
    let routed = relayed(AMPLE).await;
    let checkouts = AtomicUsize::new(0);
    let checked_out = || {
        checkouts.fetch_add(1, Ordering::SeqCst);
    };
    let opening = TransactionOpening {
        mode: READING,
        checked_out: &checked_out,
    };
    let source = routed.login();
    routed.relay.stall_at("start transaction");
    let acquiring = source.acquire(ReadPolicy::ReaderPreferred, Some(opening));
    let losing = async {
        routed.relay.stalled().await;
        let before_begin = checkouts.load(Ordering::SeqCst);
        routed.lose_stalled_session().await;
        before_begin
    };
    let (acquired, on_the_reader) = tokio::join!(acquiring, losing);
    let routed = acquired.unwrap();
    assert_eq!(routed.selection, moved_for(FallbackReason::ConnectionLost));
    assert_eq!((on_the_reader, checkouts.load(Ordering::SeqCst)), (1, 2));
    finished(routed.connection, TransactionEnd::Commit).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reader_lost_later_or_asked_for_strictly_ends_the_acquisition_there() {
    let routed = relayed(AMPLE).await;
    for (source, policy, lost_at) in [
        (
            routed.tenant(),
            ReadPolicy::ReaderPreferred,
            "start transaction",
        ),
        (routed.tenant(), ReadPolicy::ReaderOnly, "set role"),
        (routed.login(), ReadPolicy::ReaderOnly, "start transaction"),
    ] {
        routed.relay.stall_at(lost_at);
        let acquiring = source.acquire(policy, Some(READING.into()));
        let (refused, ()) = tokio::join!(acquiring, routed.lose_stalled_session());
        let failed = refused.err().unwrap();
        assert_eq!(failed.selection, ON_THE_READER, "{policy:?} at {lost_at}");
        assert_eq!(
            ended(&failed),
            (
                Route::Reader,
                Some(ConnectionAcquisitionReason::Unavailable),
                Some(invalidated(CleanupCode::StateUnreadable))
            )
        );
    }
    assert_eq!(routed.reports.made(), []);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_writer_that_gives_nothing_leaves_the_lost_reader_s_disposal_on_the_failure() {
    let routed = relayed_with(
        AMPLE,
        |writer| writer.max_size(1).max_waiting(0),
        |reader| reader,
    )
    .await;
    let _writing = lease_on(routed.runtime.as_ref(), Route::Writer)
        .await
        .unwrap();
    let source = routed.login();
    routed.relay.stall_at("start transaction");
    let acquiring = source.acquire(ReadPolicy::ReaderPreferred, Some(READING.into()));
    let (refused, ()) = tokio::join!(acquiring, routed.lose_stalled_session());
    let failed = refused.err().unwrap();
    assert_eq!(failed.selection, moved_for(FallbackReason::ConnectionLost));
    assert_eq!(
        ended(&failed),
        (
            Route::Writer,
            Some(ConnectionAcquisitionReason::QueueRejected),
            Some(invalidated(CleanupCode::StateUnreadable))
        )
    );
    assert_eq!(
        failed.to_string(),
        "on the writer after the reader's connection was lost, \
         no connection was acquired: the waiting queue is full"
    );
    assert_eq!(routed.reports.made(), []);
}
