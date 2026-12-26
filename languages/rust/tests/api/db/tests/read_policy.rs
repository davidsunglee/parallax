mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use common::{AppError, TestDatabase, app_failure, binding, failure};
use parallax::prelude::*;
use parallax::{
    Database, ErrorKind, IsolationLevel, ReadPolicy, ResourceReport, RouteReadiness, ScopedDatabase,
};
use parallax_fixture_db::{
    DEFAULT_ROLE, PINNED_POSTGRES, Route, TENANT_ROLE, TcpRelay, provisioner,
};
use parallax_lifecycle_recorder::{EventField, LifecycleRecorder};
use parallax_postgres::{PostgresAdapter, PostgresRole, ReaderStartup};

/// An object of a view that answers what each session reading it is.
#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "witness")]
pub struct Witness {
    #[parallax(primary_key)]
    pub id: i64,
    pub session: String,
    pub role: String,
}

fn model() -> TypedModel {
    TypedModel::builder().entity::<Witness>().build().unwrap()
}

async fn database() -> TestDatabase {
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    database
        .query(
            "create schema px; create view px.witness as \
             select id, current_setting('application_name') as session, \
             cast(current_user as text) as role from generate_series(1::bigint, 3) as id",
        )
        .await;
    for role in [DEFAULT_ROLE, TENANT_ROLE] {
        database.grant_tables("px", role).await;
    }
    database
}

/// A root with a reader beside its writer.
async fn routed(database: &TestDatabase) -> Database {
    let adapter = PostgresAdapter::builder(database.application_endpoint())
        .reader(database.application_reader_endpoint())
        .build();
    Database::connect(adapter, model(), binding())
        .await
        .unwrap()
}

/// How long a connection of a [`relayed`] reader serves.
const LIFETIME: Duration = Duration::from_millis(1);

/// Closes the reader's address and outlives the connections it already has.
async fn lose_reader(relay: &TcpRelay) {
    relay.refuse();
    tokio::time::sleep(LIFETIME * 10).await;
}

/// A root whose reader is reached through `relay` and keeps no connection
/// longer than [`LIFETIME`].
async fn relayed(database: &TestDatabase, relay: &TcpRelay) -> Database {
    let reader = database
        .application_reader_endpoint_through(relay, database.password())
        .min_size(0)
        .max_lifetime(LIFETIME);
    let adapter = PostgresAdapter::builder(database.application_endpoint())
        .reader(reader)
        .build();
    Database::connect(adapter, model(), binding())
        .await
        .unwrap()
}

/// The session each of `scope`'s reads outside a writable transaction ran on:
/// a find, a page, each page of a stream and a read-only transaction.
async fn reading_sessions(scope: &ScopedDatabase) -> Vec<String> {
    let mut sessions: Vec<_> = scope
        .find(Witness::all())
        .await
        .unwrap()
        .iter()
        .map(|witness| witness.session.clone())
        .collect();
    let page = scope.page(Witness::all(), 1).await.unwrap();
    sessions.extend(page.iter().map(|witness| witness.session.clone()));
    let mut stream = scope.stream(Witness::all()).page_size(1);
    while let Some(witness) = stream.try_next().await.unwrap() {
        sessions.push(witness.session.clone());
    }
    let transacted = scope
        .read_only(async |tx| Ok::<_, AppError>(tx.find(Witness::all()).await?))
        .await
        .unwrap();
    sessions.extend(transacted.iter().map(|witness| witness.session.clone()));
    sessions.dedup();
    sessions
}

/// The session a writable transaction of `scope` runs on.
async fn writing_session(scope: &ScopedDatabase) -> String {
    scope
        .transact(async |tx| {
            let witness = tx.find(Witness::filter(|w| w.id.eq(1))).one().await?;
            Ok::<_, AppError>(witness.session.clone())
        })
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn reads_run_on_the_route_their_policy_requests_and_writes_on_the_writer() {
    let database = database().await;
    let [writer, reader] =
        [Route::Writer, Route::Reader].map(|route| database.application_name(route));
    let root = routed(&database).await;
    let by_default = root.using_database_login();
    let on_writer = |root: &Database| root.with_read_policy(ReadPolicy::WriterOnly).unwrap();
    for (scope, route) in [
        (by_default.clone(), &reader),
        (on_writer(&root).using_database_login(), &writer),
        (
            by_default.with_read_policy(ReadPolicy::WriterOnly).unwrap(),
            &writer,
        ),
        (
            on_writer(&root)
                .using_database_login()
                .with_read_policy(ReadPolicy::ReaderOnly)
                .unwrap(),
            &reader,
        ),
    ] {
        assert_eq!(
            reading_sessions(&scope).await,
            [route.as_str()],
            "{scope:?}"
        );
        assert_eq!(writing_session(&scope).await, writer, "{scope:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_policy_composes_with_options_and_a_principal() {
    let database = database().await;
    let reader = database.application_name(Route::Reader);
    let scope = routed(&database)
        .await
        .with_read_policy(ReadPolicy::ReaderOnly)
        .unwrap()
        .with_isolation(IsolationLevel::RepeatableRead)
        .using_principal("ada", PostgresRole::new(TENANT_ROLE).unwrap())
        .unwrap()
        .with_read_policy(ReadPolicy::ReaderOnly)
        .unwrap();
    let (isolation, read) = scope
        .read_only(async |tx| {
            let witness = tx.find(Witness::filter(|w| w.id.eq(1))).one().await?;
            Ok::<_, AppError>((tx.options().isolation(), Witness::clone(&witness)))
        })
        .await
        .unwrap();
    assert_eq!(isolation, IsolationLevel::RepeatableRead);
    assert_eq!(
        read,
        Witness {
            id: 1,
            session: reader,
            role: TENANT_ROLE.to_owned()
        }
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reader_the_adapter_does_not_have_is_refused_as_the_policy_is_derived() {
    let database = database().await;
    let adapter = PostgresAdapter::builder(database.application_endpoint()).build();
    let root = Database::connect(adapter, model(), binding())
        .await
        .unwrap();
    let scope = root.using_database_login();
    let undeclared = (ErrorKind::Usage, "read-route-undeclared");
    for policy in [ReadPolicy::ReaderOnly, ReadPolicy::ReaderPreferred] {
        assert_eq!(failure(root.with_read_policy(policy)), undeclared);
        assert_eq!(failure(scope.with_read_policy(policy)), undeclared);
    }
    let writer = database.application_name(Route::Writer);
    assert_eq!(reading_sessions(&scope).await, [writer.as_str()]);
    let stated = scope.with_read_policy(ReadPolicy::WriterOnly).unwrap();
    assert_eq!(reading_sessions(&stated).await, [writer.as_str()]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_level_the_reader_cannot_begin_is_refused_until_the_writer_is_asked() {
    let database = database().await;
    let scope = routed(&database)
        .await
        .using_database_login()
        .with_isolation(IsolationLevel::Serializable);
    let entered = AtomicUsize::new(0);
    let refused = scope
        .read_only(async |_| {
            entered.fetch_add(1, Ordering::SeqCst);
            Ok::<_, AppError>(())
        })
        .await;
    assert_eq!(
        (app_failure(refused), entered.into_inner()),
        ((ErrorKind::Usage, "reader-isolation-unsupported"), 0)
    );
    let on_writer = scope.with_read_policy(ReadPolicy::WriterOnly).unwrap();
    let writer = database.application_name(Route::Writer);
    assert_eq!(reading_sessions(&on_writer).await, [writer.as_str()]);
    assert_eq!(writing_session(&scope).await, writer);

    let reader = database.application_name(Route::Reader);
    let preferred = scope.with_read_policy(ReadPolicy::ReaderPreferred).unwrap();
    assert_eq!(
        reading_sessions(&preferred).await,
        [reader.as_str(), writer.as_str()],
        "only the read-only transaction leaves the reader"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn preferred_reads_run_on_the_writer_through_the_reader_s_outage_alone() {
    let database = database().await;
    let [writer, reader] =
        [Route::Writer, Route::Reader].map(|route| database.application_name(route));
    let relay = database.relay().await;
    let scope = relayed(&database, &relay)
        .await
        .with_read_policy(ReadPolicy::ReaderPreferred)
        .unwrap()
        .using_principal("ada", PostgresRole::new(TENANT_ROLE).unwrap())
        .unwrap();
    assert_eq!(reading_sessions(&scope).await, [reader.as_str()]);
    lose_reader(&relay).await;
    assert_eq!(reading_sessions(&scope).await, [writer.as_str()]);
    let one = Witness::filter(|w| w.id.eq(1));
    let moved = scope.find(one).one().await.unwrap();
    assert_eq!(moved.role, TENANT_ROLE);
    relay.resume();
    assert_eq!(reading_sessions(&scope).await, [reader.as_str()]);
    assert_eq!(writing_session(&scope).await, writer);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stream_that_moved_to_the_writer_reads_its_later_pages_there() {
    let database = database().await;
    let [writer, reader] =
        [Route::Writer, Route::Reader].map(|route| database.application_name(route));
    let relay = database.relay().await;
    let scope = relayed(&database, &relay)
        .await
        .using_database_login()
        .with_read_policy(ReadPolicy::ReaderPreferred)
        .unwrap();
    let mut stream = scope.stream(Witness::all()).page_size(1);
    let first = stream.try_next().await.unwrap().unwrap();
    assert_eq!(first.session, reader);
    lose_reader(&relay).await;
    let second = stream.try_next().await.unwrap().unwrap();
    assert_eq!(second.session, writer);
    relay.resume();
    let third = stream.try_next().await.unwrap().unwrap();
    assert_eq!(third.session, writer);
    let one = Witness::filter(|w| w.id.eq(1));
    let next = scope.find(one).one().await.unwrap();
    assert_eq!(next.session, reader, "another read asks the reader");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_root_that_requires_a_reader_it_cannot_reach_does_not_open() {
    let database = database().await;
    let adapter = PostgresAdapter::builder(database.endpoint())
        .reader(database.unreachable_reader_endpoint())
        .reader_startup(ReaderStartup::Required)
        .build();
    let error = Database::connect(adapter, model(), binding())
        .await
        .unwrap_err();
    assert_eq!(
        (error.kind(), error.code()),
        (ErrorKind::Unavailable, "database-not-ready")
    );
    assert!(error.to_string().contains("reader"), "{error}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_root_opens_without_its_reader_and_reads_there_once_it_can_be_reached() {
    let database = database().await;
    let [writer, reader] =
        [Route::Writer, Route::Reader].map(|route| database.application_name(route));
    let relay = database.relay().await;
    relay.refuse();
    let endpoint = database.application_reader_endpoint_through(&relay, database.password());
    let adapter = PostgresAdapter::builder(database.application_endpoint())
        .reader(endpoint.min_size(0))
        .build();
    let recorder = LifecycleRecorder::default();
    let strict = Database::connect(adapter, model(), binding())
        .add_lifecycle_provider(recorder.clone())
        .await
        .unwrap()
        .using_database_login();
    let preferred = strict
        .with_read_policy(ReadPolicy::ReaderPreferred)
        .unwrap();
    let reached = |readiness| ResourceReport::Readiness {
        route: Route::Reader,
        readiness,
    };
    let deferred = reached(RouteReadiness::Pending);
    assert_eq!(recorder.resource_reports(), [deferred]);
    assert_eq!(
        failure(strict.find(Witness::all()).await),
        (ErrorKind::Unavailable, "connection-unavailable")
    );
    assert_eq!(
        acquired(&recorder),
        [("reader".to_owned(), Some("unavailable".to_owned()), None)]
    );
    assert_eq!(reading_sessions(&preferred).await, [writer.as_str()]);
    let moved = ("writer".to_owned(), None, Some("unavailable".to_owned()));
    assert_eq!(acquired(&recorder)[1], moved);
    assert_eq!(writing_session(&strict).await, writer);
    assert_eq!(recorder.resource_reports(), [deferred]);
    relay.resume();
    assert_eq!(reading_sessions(&preferred).await, [reader.as_str()]);
    assert_eq!(reading_sessions(&strict).await, [reader.as_str()]);
    let verified = reached(RouteReadiness::Verified);
    assert_eq!(recorder.resource_reports(), [deferred, verified]);
}

/// The route of each acquisition a handler was told the end of, why it failed
/// where it did, and why it moved to the writer where it had.
fn acquired(recorder: &LifecycleRecorder) -> Vec<(String, Option<String>, Option<String>)> {
    recorder
        .events()
        .iter()
        .filter(|event| event.transition == "acquisitionFinished")
        .map(|event| {
            let [route, reason, fallback] =
                [EventField::Route, EventField::Reason, EventField::Fallback]
                    .map(|field| event.text(field).map(str::to_owned));
            (route.unwrap(), reason, fallback)
        })
        .collect()
}
