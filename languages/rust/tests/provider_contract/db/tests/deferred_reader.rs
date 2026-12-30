mod common;

use std::time::{Duration, Instant};

use common::{
    Acquired, Counted, DEFERRED, Delayed, Established, ON_THE_READER, RETURNED, Reports,
    acquisition_reason, database, ended, ended_on_the_reader, established, eventually, finished,
    invalidated, lease_on, lose_stalled_reader, met, moved_for, open_adapter, open_deferring,
    open_reporting, released, sampled, served, session, told,
};
use parallax_core::{
    AccessMode, CleanupCode, CleanupOccasion, ConnectionAcquisitionReason, Credentials,
    DatabasePort, DatabaseStartupError, DatabaseStartupPhase, FallbackReason, IsolationLevel,
    Password, PoolPurpose, PortError, ReadPolicy, Route, RouteReadiness, RoutedConnectionFailure,
    TransactionEnd, TransactionMode,
};
use parallax_fixture_db::{DEFAULT_ROLE, TENANT_ROLE, TcpRelay, TestDatabase};
use parallax_postgres::{PostgresAdapter, PostgresEndpoint, PostgresRole, ReaderStartup};

const READING: TransactionMode = TransactionMode {
    access: AccessMode::ReadOnly,
    isolation: IsolationLevel::RepeatableRead,
};

/// A budget no test waits out.
const AMPLE: Duration = Duration::from_secs(60);
/// A budget a test waits out.
const SHORT: Duration = Duration::from_secs(1);

/// Text only the readiness proof sends.
const PROOF: &str = "session_user";

/// What becomes of a connection its proof did not clear.
const DISPOSED: Option<Established> = Some(invalidated(CleanupCode::Suspect));

/// The reader's endpoint, which connects for each lease, so that a proof run
/// again is prepared again and the relay sees its text.
fn reader_through(
    database: &TestDatabase,
    relay: &TcpRelay,
    credentials: impl Into<Credentials>,
) -> PostgresEndpoint {
    database
        .application_reader_endpoint_through(relay, credentials)
        .min_size(0)
        .max_lifetime(Duration::from_millis(1))
}

/// A runtime opened while its reader's relay let no connection through.
struct Deferred {
    database: TestDatabase,
    relay: TcpRelay,
    /// Asked for the reader's password once for each connection dialed.
    reading: Counted,
    reports: Reports,
    runtime: Box<dyn DatabasePort>,
}

/// The runtime of `writer`, whose reader authenticates the application login.
async fn deferred_with(
    budget: Duration,
    writer: impl FnOnce(&TestDatabase) -> PostgresEndpoint,
) -> Deferred {
    let database = database().await;
    let relay = database.relay().await;
    let reading = Counted::new(database.password());
    let reader = reader_through(&database, &relay, reading.clone());
    relay.refuse();
    let adapter = PostgresAdapter::builder(writer(&database)).reader(reader);
    let reports = Reports::default();
    let runtime = open_reporting(adapter, budget, reports.sink())
        .await
        .unwrap();
    assert_eq!(reports.made(), [DEFERRED]);
    Deferred {
        database,
        relay,
        reading,
        reports,
        runtime,
    }
}

async fn deferred(budget: Duration) -> Deferred {
    deferred_with(budget, TestDatabase::application_endpoint).await
}

impl Deferred {
    async fn acquire(&self, policy: ReadPolicy) -> Acquired {
        self.runtime.login_source().acquire(policy, None).await
    }

    async fn acquire_as_tenant(
        &self,
        policy: ReadPolicy,
        mode: Option<TransactionMode>,
    ) -> Acquired {
        let role = PostgresRole::new(TENANT_ROLE).unwrap();
        let source = self.runtime.principal_source(role.into()).unwrap();
        source.acquire(policy, mode.map(Into::into)).await
    }

    /// Asserts that the reader's pool reads `readiness`, and that it alone was
    /// reported after the deferral.
    fn assert_settled(&self, readiness: RouteReadiness) {
        assert_eq!(self.readiness(), readiness);
        assert_reached(&self.reports, readiness);
    }

    fn readiness(&self) -> RouteReadiness {
        reader_readiness(self.runtime.as_ref())
    }

    /// Asserts that the reader's next connection still runs the proof, and
    /// loses that connection there.
    async fn assert_proof_owed(&self) {
        self.relay.stall_at(PROOF);
        let (refused, ()) = tokio::join!(
            lease_on(self.runtime.as_ref(), Route::Reader),
            lose_stalled_reader(&self.database, &self.relay)
        );
        assert_eq!(
            ended(&refused.err().unwrap()),
            (
                Route::Reader,
                Some(ConnectionAcquisitionReason::Unavailable),
                Some(invalidated(CleanupCode::StateUnreadable))
            )
        );
    }

    /// Asserts that the reader serves without running the proof again.
    async fn assert_proved(&self) {
        self.relay.stall_at(PROOF);
        let serving = self.acquire(ReadPolicy::ReaderOnly);
        let acquired = tokio::time::timeout(Duration::from_secs(10), serving).await;
        let (selection, _) = served(acquired.expect("a proved reader runs no proof")).await;
        assert_eq!(selection, ON_THE_READER);
        self.relay.resume();
    }
}

fn reader_readiness(runtime: &dyn DatabasePort) -> RouteReadiness {
    let sampled = sampled(runtime, Route::Reader, PoolPurpose::Application);
    sampled.unwrap().1
}

/// Asserts that `reports` hold one deferral of the reader and then `readiness`.
fn assert_reached(reports: &Reports, readiness: RouteReadiness) {
    let reached = [RouteReadiness::Pending, readiness].map(|reached| (Route::Reader, reached));
    assert_eq!(reports.reached(), reached);
}

/// Asserts that `failed` met a reader refused for the login it authenticated.
fn assert_refused(failed: &RoutedConnectionFailure, release: Option<Established>) {
    assert_eq!(failed.selection, ON_THE_READER);
    assert_eq!(
        ended(failed),
        (
            Route::Reader,
            Some(ConnectionAcquisitionReason::PreparationFailed),
            release
        )
    );
    let told = told(failed);
    assert!(told.contains("another login than the writer"), "{told}");
}

fn unready(refused: Result<Box<dyn DatabasePort>, PortError>) -> DatabaseStartupError {
    match refused.err() {
        Some(PortError::Startup(startup)) => startup,
        other => panic!("the open fails its readiness, not {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_deferred_reader_serves_once_it_can_be_reached() {
    let opened = deferred(AMPLE).await;
    let writer = opened.database.application_name(Route::Writer);
    let reader = opened.database.application_name(Route::Reader);
    assert!(opened.runtime.declared_routes().reader.is_some());
    assert_eq!(
        ended_on_the_reader(opened.acquire(ReadPolicy::ReaderOnly).await),
        Some(ConnectionAcquisitionReason::Unavailable)
    );
    assert_eq!(
        served(opened.acquire(ReadPolicy::ReaderPreferred).await).await,
        (
            moved_for(FallbackReason::Unavailable),
            (writer, DEFAULT_ROLE.to_owned())
        )
    );

    opened.relay.resume();
    let proving = opened
        .acquire_as_tenant(ReadPolicy::ReaderPreferred, Some(READING))
        .await
        .unwrap();
    assert_eq!(proving.selection, ON_THE_READER);
    assert_eq!(
        session(proving.connection.as_ref()).await,
        (reader, TENANT_ROLE.to_owned())
    );
    assert_eq!(
        finished(proving.connection, TransactionEnd::Commit).await,
        RETURNED
    );
    opened.assert_proved().await;
    opened.assert_settled(RouteReadiness::Verified);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_deferred_reader_that_keeps_a_minimum_reconnects_unasked_and_still_owes_its_proof() {
    let database = database().await;
    let relay = database.relay().await;
    let reader = database
        .application_reader_endpoint_through(&relay, database.password())
        .idle_timeout(Duration::from_millis(100));
    relay.refuse();
    let runtime = open_deferring(database.application_endpoint(), reader, AMPLE)
        .await
        .unwrap();
    relay.resume();
    eventually("the reader's upkeep connecting", || async {
        database.sessions_on(Route::Reader).await > 0
    })
    .await;
    relay.stall_at(PROOF);
    let proving = async {
        relay.stalled().await;
        relay.resume();
    };
    let (leased, ()) = tokio::join!(lease_on(runtime.as_ref(), Route::Reader), proving);
    assert_eq!(released(leased.unwrap().release()).await, RETURNED);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reader_proved_as_the_adapter_opens_owes_no_proof_later() {
    for startup in [ReaderStartup::Required, ReaderStartup::Deferrable] {
        let database = database().await;
        let relay = database.relay().await;
        let reading = Counted::new(database.password());
        let reader = reader_through(&database, &relay, reading.clone());
        let adapter = PostgresAdapter::builder(database.application_endpoint())
            .reader(reader)
            .reader_startup(startup);
        let reports = Reports::default();
        let runtime = open_reporting(adapter, AMPLE, reports.sink())
            .await
            .unwrap();
        let opened = Deferred {
            database,
            relay,
            reading,
            reports,
            runtime,
        };
        opened.assert_proved().await;
        assert_eq!(opened.readiness(), RouteReadiness::Verified);
        assert_eq!(opened.reports.made(), []);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_required_reader_that_is_unavailable_fails_the_open() {
    let database = database().await;
    let adapter = PostgresAdapter::builder(database.endpoint())
        .reader(database.unreachable_reader_endpoint())
        .reader_startup(ReaderStartup::Required);
    let startup = unready(open_adapter(adapter, AMPLE).await);
    assert_eq!(
        (startup.route(), acquisition_reason(startup.cause())),
        (
            Route::Reader,
            Some(ConnectionAcquisitionReason::Unavailable)
        )
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_open_dropped_during_a_proof_reports_its_release_as_the_startup_s() {
    let database = database().await;
    let relay = database.relay().await;
    relay.stall_at(PROOF);
    let adapter = PostgresAdapter::builder(database.application_endpoint_through(&relay));
    let reports = Reports::default();
    tokio::select! {
        _ = open_reporting(adapter, AMPLE, reports.sink()) => panic!("the proof is stalled"),
        () = relay.stalled() => {}
    }
    let left = met(CleanupOccasion::Startup, CleanupCode::Suspect);
    assert_eq!(reports.made(), [left]);
    relay.resume();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_proof_unanswered_within_the_budget_fails_the_open_or_defers_the_reader() {
    let database = database().await;
    let relay = database.relay().await;
    for startup in [ReaderStartup::Required, ReaderStartup::Deferrable] {
        relay.stall_at(PROOF);
        let reader = database.application_reader_endpoint_through(&relay, database.password());
        let adapter = PostgresAdapter::builder(database.application_endpoint())
            .reader(reader.min_size(0))
            .reader_startup(startup);
        let reports = Reports::default();
        let started = Instant::now();
        let opened = open_reporting(adapter, SHORT, reports.sink()).await;
        let waited = started.elapsed();
        assert!(waited >= SHORT && waited < SHORT * 2, "{waited:?}");
        relay.resume();
        if startup == ReaderStartup::Deferrable {
            let left = met(CleanupOccasion::Startup, CleanupCode::Suspect);
            assert_eq!(reports.made(), [left, DEFERRED]);
            lease_on(opened.unwrap().as_ref(), Route::Reader)
                .await
                .unwrap();
        } else {
            assert_eq!(reports.made(), []);
            let refused = unready(opened);
            assert_eq!(
                (
                    refused.route(),
                    refused.phase(),
                    acquisition_reason(refused.cause()),
                    refused.release().map(established)
                ),
                (
                    Route::Reader,
                    DatabaseStartupPhase::Probe,
                    Some(ConnectionAcquisitionReason::Timeout),
                    DISPOSED
                )
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn deferral_waits_out_a_spent_budget_and_a_connection_lost_at_the_proof() {
    let database = database().await;
    let slow = Delayed::new(database.password(), SHORT * 5);
    let started = Instant::now();
    let runtime = open_deferring(
        database.endpoint(),
        database.reader_endpoint_with(slow).min_size(0),
        SHORT,
    )
    .await
    .unwrap();
    assert!(
        started.elapsed() >= SHORT,
        "the reader has the whole budget"
    );
    lease_on(runtime.as_ref(), Route::Writer).await.unwrap();

    let relay = database.relay().await;
    let reader = database
        .application_reader_endpoint_through(&relay, database.password())
        .min_size(0);
    relay.stall_at(PROOF);
    let adapter = PostgresAdapter::builder(database.application_endpoint())
        .reader(reader)
        .reader_startup(ReaderStartup::Deferrable);
    let reports = Reports::default();
    let (opened, ()) = tokio::join!(
        open_reporting(adapter, AMPLE, reports.sink()),
        lose_stalled_reader(&database, &relay)
    );
    let lost = met(CleanupOccasion::Startup, CleanupCode::StateUnreadable);
    assert_eq!(reports.made(), [lost, DEFERRED]);
    lease_on(opened.unwrap().as_ref(), Route::Reader)
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn deferral_opens_over_no_other_failure_of_the_reader() {
    let database = database().await;
    let refusing = Counted::new(database.password());
    refusing.refuse();
    let wrong = || database.reader_endpoint_with(Password::new("wrong"));
    for (reader, phase, reason) in [
        (
            wrong().min_size(0),
            DatabaseStartupPhase::Acquire,
            Some(ConnectionAcquisitionReason::AuthenticationRefused),
        ),
        // Retried until the budget is spent, with the refusal on record.
        (
            wrong(),
            DatabaseStartupPhase::Acquire,
            Some(ConnectionAcquisitionReason::AuthenticationRefused),
        ),
        (
            database.reader_endpoint_with(refusing).min_size(0),
            DatabaseStartupPhase::Acquire,
            Some(ConnectionAcquisitionReason::CredentialsRefused),
        ),
        (
            database.missing_database_endpoint().min_size(0),
            DatabaseStartupPhase::Acquire,
            Some(ConnectionAcquisitionReason::PreparationFailed),
        ),
        (
            database.driver_managed_endpoint_on(Route::Reader),
            DatabaseStartupPhase::Probe,
            None,
        ),
    ] {
        let startup = unready(open_deferring(database.endpoint(), reader, SHORT).await);
        assert_eq!(
            (
                startup.route(),
                startup.phase(),
                acquisition_reason(startup.cause())
            ),
            (Route::Reader, phase, reason)
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pending_reader_that_authenticates_another_login_is_refused_for_good() {
    let opened = deferred_with(AMPLE, TestDatabase::endpoint).await;
    opened.relay.resume();
    let mismatched = opened.acquire(ReadPolicy::ReaderPreferred).await;
    assert_refused(&mismatched.err().unwrap(), DISPOSED);
    let dialed = opened.reading.asked();
    for policy in [ReadPolicy::ReaderPreferred, ReadPolicy::ReaderOnly] {
        let refused = opened.acquire(policy).await;
        assert_refused(&refused.err().unwrap(), None);
        let refused = opened.acquire_as_tenant(policy, Some(READING)).await;
        assert_refused(&refused.err().unwrap(), None);
    }
    assert_eq!(
        opened.reading.asked(),
        dialed,
        "a refused reader is not asked"
    );
    opened.assert_settled(RouteReadiness::Refused);
    lease_on(opened.runtime.as_ref(), Route::Writer)
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_acquisition_that_waits_as_the_reader_is_refused_ends_as_refused() {
    let database = database().await;
    let relay = database.relay().await;
    let reader = database
        .application_reader_endpoint_through(&relay, database.password())
        .min_size(0);
    relay.refuse();
    let runtime = open_deferring(database.endpoint(), reader.max_size(1), AMPLE)
        .await
        .unwrap();
    relay.resume();
    relay.stall_at(PROOF);
    let source = runtime.login_source();
    let proving = source.acquire(ReadPolicy::ReaderOnly, None);
    let waiting = async {
        relay.stalled().await;
        let mut waiting = source.acquire(ReadPolicy::ReaderPreferred, None);
        tokio::select! {
            biased;
            _ = &mut waiting => panic!("the reader's one connection is held"),
            () = std::future::ready(()) => {}
        }
        relay.resume();
        waiting.await
    };
    let (mismatched, waited) = tokio::join!(proving, waiting);
    assert_refused(&mismatched.err().unwrap(), DISPOSED);
    // Its own connection runs no proof, so nothing is wrong with it.
    assert_refused(&waited.err().unwrap(), Some(RETURNED));
}

/// A runtime whose pending reader is reached through either of two relays,
/// under a login a test can rename between two connections' proofs.
struct TwoProofs {
    database: TestDatabase,
    relays: [TcpRelay; 2],
    reports: Reports,
    runtime: Box<dyn DatabasePort>,
}

impl TwoProofs {
    async fn open() -> Self {
        let database = database().await;
        database.set_own_password("own").await;
        let relays = [database.relay().await, database.relay().await];
        let [first, second] = &relays;
        let reader =
            database.own_login_reader_endpoint_through([first, second], Password::new("own"));
        relays.iter().for_each(TcpRelay::refuse);
        let writer = database.own_login_endpoint(Route::Writer, Password::new("own"));
        let adapter = PostgresAdapter::builder(writer).reader(reader.min_size(0));
        let reports = Reports::default();
        let runtime = open_reporting(adapter, AMPLE, reports.sink())
            .await
            .unwrap();
        Self {
            database,
            relays,
            reports,
            runtime,
        }
    }

    /// Holds one acquisition's proof on the first relay while `meanwhile`
    /// runs, and answers how that acquisition ended.
    async fn overtaken_by(
        &self,
        policy: ReadPolicy,
        meanwhile: impl Future<Output = ()>,
    ) -> Acquired {
        let [first, second] = &self.relays;
        first.resume();
        first.stall_at(PROOF);
        let source = self.runtime.login_source();
        let held = source.acquire(policy, None);
        let overtaking = async {
            first.stalled().await;
            first.refuse();
            second.resume();
            meanwhile.await;
            first.resume();
        };
        tokio::join!(held, overtaking).0
    }

    /// Refuses the reader through the second relay, leaving its login as it
    /// was.
    async fn refuse_reader(&self) {
        let [_, second] = &self.relays;
        second.stall_at(PROOF);
        let renaming = async {
            second.stalled().await;
            self.database.rename_own_login().await;
            second.resume();
        };
        let mismatching = lease_on(self.runtime.as_ref(), Route::Reader);
        let (mismatched, ()) = tokio::join!(mismatching, renaming);
        assert_refused(&mismatched.err().unwrap(), DISPOSED);
        self.database.restore_own_login().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_proof_that_holds_after_a_refusal_admits_nothing() {
    let proofs = TwoProofs::open().await;
    let held = proofs.overtaken_by(ReadPolicy::ReaderOnly, proofs.refuse_reader());
    assert_refused(&held.await.err().unwrap(), DISPOSED);
    let later = lease_on(proofs.runtime.as_ref(), Route::Reader).await;
    assert_refused(&later.err().unwrap(), None);
    assert_reached(&proofs.reports, RouteReadiness::Refused);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_proof_lost_after_a_refusal_moves_no_acquisition_to_the_writer() {
    let proofs = TwoProofs::open().await;
    let held = proofs.overtaken_by(ReadPolicy::ReaderPreferred, async {
        proofs.refuse_reader().await;
        proofs.database.terminate_sessions_on(Route::Reader).await;
        eventually("the held session ending", || async {
            proofs.database.sessions_on(Route::Reader).await == 0
        })
        .await;
    });
    let lost = Some(invalidated(CleanupCode::StateUnreadable));
    assert_refused(&held.await.err().unwrap(), lost);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mismatch_after_a_proof_that_held_fails_its_own_acquisition_alone() {
    let proofs = TwoProofs::open().await;
    let held = proofs.overtaken_by(ReadPolicy::ReaderOnly, async {
        lease_on(proofs.runtime.as_ref(), Route::Reader)
            .await
            .unwrap();
        proofs.database.rename_own_login().await;
    });
    assert_refused(&held.await.err().unwrap(), DISPOSED);
    proofs.database.restore_own_login().await;
    lease_on(proofs.runtime.as_ref(), Route::Reader)
        .await
        .unwrap();
    assert_eq!(
        reader_readiness(proofs.runtime.as_ref()),
        RouteReadiness::Verified
    );
    assert_reached(&proofs.reports, RouteReadiness::Verified);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connection_lost_at_the_proof_moves_a_preferred_acquisition_and_no_strict_one() {
    let opened = deferred(AMPLE).await;
    opened.relay.resume();
    opened.assert_proof_owed().await;

    opened.relay.stall_at(PROOF);
    let (moved, ()) = tokio::join!(
        opened.acquire_as_tenant(ReadPolicy::ReaderPreferred, Some(READING)),
        lose_stalled_reader(&opened.database, &opened.relay)
    );
    assert_eq!(
        served(moved).await,
        (
            moved_for(FallbackReason::ConnectionLost),
            (
                opened.database.application_name(Route::Writer),
                TENANT_ROLE.to_owned()
            )
        )
    );
    opened.assert_proof_owed().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connection_lost_after_the_proof_ends_a_preferred_acquisition_on_the_reader() {
    for (tenant, lost_at) in [(true, "set role"), (false, "start transaction")] {
        let opened = deferred(AMPLE).await;
        opened.relay.resume();
        opened.relay.stall_at(lost_at);
        let acquiring = async {
            if tenant {
                opened
                    .acquire_as_tenant(ReadPolicy::ReaderPreferred, Some(READING))
                    .await
            } else {
                let source = opened.runtime.login_source();
                source
                    .acquire(ReadPolicy::ReaderPreferred, Some(READING.into()))
                    .await
            }
        };
        let (lost, ()) = tokio::join!(
            acquiring,
            lose_stalled_reader(&opened.database, &opened.relay)
        );
        assert_eq!(
            ended_on_the_reader(lost),
            Some(ConnectionAcquisitionReason::Unavailable),
            "{lost_at}"
        );
        opened.assert_proved().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_proof_the_server_refuses_or_leaves_unanswered_leaves_the_reader_pending() {
    let opened = deferred(SHORT).await;
    opened.relay.resume();
    let conversion = "function pg_catalog.text(name)";
    let database = &opened.database;
    let revoke = format!("revoke execute on {conversion} from public");
    database.query(&revoke).await;
    let refused = opened.acquire(ReadPolicy::ReaderPreferred).await;
    let refused = refused.err().unwrap();
    assert_eq!(refused.selection, ON_THE_READER);
    assert_eq!(
        ended(&refused),
        (
            Route::Reader,
            Some(ConnectionAcquisitionReason::PreparationFailed),
            DISPOSED
        )
    );
    assert!(told(&refused).contains("permission denied"));
    let grant = format!("grant execute on {conversion} to public");
    database.query(&grant).await;

    opened.relay.stall_at(PROOF);
    let unanswered = opened.acquire(ReadPolicy::ReaderPreferred).await;
    let unanswered = unanswered.err().unwrap();
    assert_eq!(unanswered.selection, ON_THE_READER);
    assert_eq!(
        ended(&unanswered),
        (
            Route::Reader,
            Some(ConnectionAcquisitionReason::Timeout),
            DISPOSED
        )
    );
    opened.relay.resume();
    opened.assert_proof_owed().await;
    assert_eq!(opened.readiness(), RouteReadiness::Pending);
    assert_eq!(opened.reports.reached().len(), 1);
    lease_on(opened.runtime.as_ref(), Route::Reader)
        .await
        .unwrap();
    opened.assert_proved().await;
    opened.assert_settled(RouteReadiness::Verified);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_runtime_closed_during_the_proof_admits_nothing() {
    let opened = deferred(AMPLE).await;
    opened.relay.resume();
    opened.relay.stall_at(PROOF);
    let closing = async {
        opened.relay.stalled().await;
        opened.runtime.close();
        opened.relay.resume();
    };
    let (refused, ()) = tokio::join!(opened.acquire(ReadPolicy::ReaderPreferred), closing);
    assert_eq!(
        ended_on_the_reader(refused),
        Some(ConnectionAcquisitionReason::Closed)
    );
}
