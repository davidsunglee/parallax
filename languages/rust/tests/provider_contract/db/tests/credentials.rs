mod common;

use std::time::Duration;

use common::{
    Counted, acquisition_reason, backend, column, database, eventually, lease_on, open_routes, told,
};
use parallax_core::{AcquisitionReason, NeutralType, Password, ReleaseOutcome, Route, Value};
use parallax_fixture_db::TestDatabase;

const ROUTES: [Route; 2] = [Route::Writer, Route::Reader];

/// A source of the server's password for each route.
fn sources(database: &TestDatabase) -> [Counted; 2] {
    ROUTES.map(|_| Counted::new(database.password()))
}

fn asked(sources: &[Counted; 2]) -> [usize; 2] {
    sources.each_ref().map(Counted::asked)
}

#[tokio::test(flavor = "multi_thread")]
async fn each_route_asks_its_own_source_once_per_physical_connection() {
    let database = database().await;
    let sources = sources(&database);
    let [writer, reader] = &sources;
    let runtime = open_routes(
        database.endpoint_with(writer.clone()).min_size(0),
        database.reader_endpoint_with(reader.clone()).min_size(0),
    )
    .await
    .unwrap();
    assert_eq!(asked(&sources), [1, 1], "each route is proved once");
    let runtime = runtime.as_ref();
    for (route, grown) in [(Route::Reader, [1, 2]), (Route::Writer, [2, 2])] {
        let before = asked(&sources);
        let reused = lease_on(runtime, route).await.unwrap();
        let session = backend(reused.as_ref()).await;
        assert_eq!(asked(&sources), before, "{route} reuses its connection");
        let new = lease_on(runtime, route).await.unwrap();
        assert_ne!(backend(new.as_ref()).await, session);
        assert_eq!(asked(&sources), grown, "{route} connects on demand");
        assert_eq!(reused.release().await, ReleaseOutcome::Returned);
        assert_eq!(new.release().await, ReleaseOutcome::Returned);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_upkeep_of_each_route_asks_its_own_source() {
    let database = database().await;
    let sources = sources(&database);
    let [writer, reader] = &sources;
    let _runtime = open_routes(
        database.endpoint_with(writer.clone()).min_size(2),
        database.reader_endpoint_with(reader.clone()).min_size(3),
    )
    .await
    .unwrap();
    eventually("each minimum opening", || async {
        [
            database.sessions_on(Route::Writer).await,
            database.sessions_on(Route::Reader).await,
        ] == [2, 3]
    })
    .await;
    assert_eq!(asked(&sources), [2, 3]);
    assert_eq!(database.terminate_sessions_on(Route::Reader).await, 3);
    eventually("the reader's minimum being replaced", || async {
        reader.asked() == 6 && database.sessions_on(Route::Reader).await == 3
    })
    .await;
    assert_eq!(asked(&sources), [2, 6]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connection_replaced_at_its_lifetime_asks_its_own_route_s_source() {
    let database = database().await;
    let sources = sources(&database);
    let [writer, reader] = &sources;
    let lifetime = Duration::from_millis(300);
    let runtime = open_routes(
        database.endpoint_with(writer.clone()).min_size(0),
        database
            .reader_endpoint_with(reader.clone())
            .min_size(0)
            .max_lifetime(lifetime),
    )
    .await
    .unwrap();
    let first = lease_on(runtime.as_ref(), Route::Reader).await.unwrap();
    let retired = backend(first.as_ref()).await;
    let before = asked(&sources);
    tokio::time::sleep(lifetime).await;
    first.release().await;
    let replacement = lease_on(runtime.as_ref(), Route::Reader).await.unwrap();
    assert_ne!(backend(replacement.as_ref()).await, retired);
    assert_eq!(asked(&sources), [before[0], before[1] + 1]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rotated_password_takes_effect_at_a_route_s_next_connection() {
    let database = database().await;
    database.set_own_password("first").await;
    let sources = ROUTES.map(|_| Counted::new(Password::new("first")));
    let [writer, reader] = &sources;
    let runtime = open_routes(
        database
            .own_login_endpoint(Route::Writer, writer.clone())
            .min_size(0),
        database
            .own_login_endpoint(Route::Reader, reader.clone())
            .min_size(0),
    )
    .await
    .unwrap();
    database.set_own_password("second").await;
    for (route, source) in ROUTES.into_iter().zip(&sources) {
        let open = lease_on(runtime.as_ref(), route).await.unwrap();
        let session = backend(open.as_ref()).await;
        let stale = lease_on(runtime.as_ref(), route).await.err().unwrap();
        assert_eq!(
            (
                stale.selection.route,
                acquisition_reason(&stale.failure.error)
            ),
            (route, Some(AcquisitionReason::AuthenticationRefused))
        );
        assert!(!told(&stale).contains("first"), "{}", told(&stale));

        source.offer(Password::new("second"));
        let rotated = lease_on(runtime.as_ref(), route).await.unwrap();
        assert_ne!(backend(rotated.as_ref()).await, session);
        assert_eq!(
            backend(open.as_ref()).await,
            session,
            "{route} is undisturbed"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_source_that_refuses_ends_its_own_route_s_acquisitions_until_it_recovers() {
    let database = database().await;
    let sources = sources(&database);
    let [writer, reader] = &sources;
    let runtime = open_routes(
        database.endpoint_with(writer.clone()).min_size(0),
        database.reader_endpoint_with(reader.clone()).max_size(1),
    )
    .await
    .unwrap();
    reader.refuse();
    database.terminate_sessions_on(Route::Reader).await;
    eventually("upkeep asking for a replacement credential", || async {
        reader.asked() >= 2
    })
    .await;
    let refused = lease_on(runtime.as_ref(), Route::Reader).await.err();
    let refused = refused.unwrap();
    assert_eq!(
        (
            refused.selection.route,
            acquisition_reason(&refused.failure.error),
            refused.failure.release
        ),
        (
            Route::Reader,
            Some(AcquisitionReason::CredentialsRefused),
            None
        )
    );
    lease_on(runtime.as_ref(), Route::Writer).await.unwrap();

    reader.offer(database.password());
    lease_on(runtime.as_ref(), Route::Reader).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_login_the_driver_authenticates_serves_both_routes() {
    let database = database().await;
    let [writer, reader] = ROUTES.map(|route| database.driver_managed_endpoint_on(route));
    let runtime = open_routes(writer, reader).await.unwrap();
    for route in ROUTES {
        let lease = lease_on(runtime.as_ref(), route).await.unwrap();
        let login = column(
            lease.as_ref(),
            "select cast(session_user as text)",
            [],
            NeutralType::String,
        );
        assert_eq!(
            login.await.unwrap(),
            [Value::String(runtime.login_identity().to_string())]
        );
    }
}
