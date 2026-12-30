mod common;

use std::error::Error;
use std::time::{Duration, Instant};

use common::{
    Counted, Delayed, WriterLeases, acquisition_reason, column, database, eventually, open,
    open_within, told,
};
use parallax_core::{
    ConnectionAcquisitionReason, DatabaseStartupPhase, NeutralType, Password, PortError, Route,
    Value,
};

fn startup(
    error: &PortError,
) -> Option<(DatabaseStartupPhase, Option<ConnectionAcquisitionReason>)> {
    match error {
        PortError::Startup(startup) => {
            assert_eq!(startup.route(), Route::Writer);
            Some((startup.phase(), acquisition_reason(startup.cause())))
        }
        _ => None,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn driver_managed_credentials_authenticate_a_trusted_login() {
    let database = database().await;
    let runtime = open(database.driver_managed_endpoint()).await.unwrap();
    assert_eq!(&*runtime.login_identity(), "parallax_driver_managed");
    let lease = runtime.login_source().lease(None).await.unwrap();
    let user = column(
        lease.as_ref(),
        "select cast(current_user as text)",
        [],
        NeutralType::String,
    )
    .await
    .unwrap();
    assert_eq!(user, [Value::String("parallax_driver_managed".into())]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refusing_credential_source_fails_on_demand_readiness_at_once() {
    let database = database().await;
    let source = Counted::new(database.password());
    source.refuse();
    let refused = open(database.endpoint_with(source.clone()).min_size(0))
        .await
        .err();
    assert_eq!(source.asked(), 1);
    assert_eq!(
        refused.as_ref().and_then(startup),
        Some((
            DatabaseStartupPhase::Acquire,
            Some(ConnectionAcquisitionReason::CredentialsRefused)
        ))
    );
    let chain: Vec<String> =
        std::iter::successors(refused.as_ref().map(|error| error as &dyn Error), |error| {
            (*error).source()
        })
        .map(ToString::to_string)
        .collect();
    assert_eq!(
        chain,
        [
            "the database's writer did not become ready while acquiring a connection",
            "no connection was acquired: no credential was produced",
            "the credential source produced no credential",
            "the vault refused",
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wrong_password_fails_readiness_as_refused_authentication() {
    let database = database().await;
    let wrong = database.endpoint_with(Password::new("tenant-secret"));
    let refused = open(wrong.min_size(0)).await.err();
    assert_eq!(
        refused.as_ref().and_then(startup),
        Some((
            DatabaseStartupPhase::Acquire,
            Some(ConnectionAcquisitionReason::AuthenticationRefused)
        ))
    );
    let cause = refused.as_ref().and_then(Error::source);
    let driver = cause.and_then(Error::source).map(ToString::to_string);
    assert_eq!(
        cause.map(ToString::to_string).as_deref(),
        Some("no connection was acquired: the server refused the credential")
    );
    assert!(
        driver
            .as_deref()
            .is_some_and(|text| text.contains("password authentication failed")),
        "{driver:?}"
    );
    let told = told(refused.as_ref().unwrap());
    assert!(!told.contains("tenant-secret"), "{told}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_missing_database_fails_readiness_as_failed_preparation() {
    let database = database().await;
    let refused = open(database.missing_database_endpoint().min_size(0))
        .await
        .err();
    assert_eq!(
        refused.as_ref().and_then(startup),
        Some((
            DatabaseStartupPhase::Acquire,
            Some(ConnectionAcquisitionReason::PreparationFailed)
        ))
    );
    assert_eq!(
        refused
            .as_ref()
            .and_then(Error::source)
            .map(ToString::to_string)
            .as_deref(),
        Some("no connection was acquired: the connection could not be prepared")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_credential_slower_than_the_budget_fails_readiness_as_a_timeout() {
    let database = database().await;
    let source = Delayed::new(database.password(), Duration::from_secs(5));
    let refused = open_within(database.endpoint_with(source), Duration::from_millis(200))
        .await
        .err();
    assert_eq!(
        refused.as_ref().and_then(startup),
        Some((
            DatabaseStartupPhase::Acquire,
            Some(ConnectionAcquisitionReason::Timeout)
        ))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pool_that_keeps_a_minimum_retries_a_refusal_until_the_budget_is_spent() {
    let budget = Duration::from_millis(700);
    let database = database().await;
    let refusing = Counted::new(database.password());
    refusing.refuse();
    let wrong = Counted::new(Password::new("wrong"));
    for (endpoint, reason) in [
        (
            database.endpoint_with(refusing.clone()),
            ConnectionAcquisitionReason::CredentialsRefused,
        ),
        (
            database.endpoint_with(wrong.clone()),
            ConnectionAcquisitionReason::AuthenticationRefused,
        ),
        (
            database.missing_database_endpoint(),
            ConnectionAcquisitionReason::PreparationFailed,
        ),
    ] {
        let started = Instant::now();
        let refused = open_within(endpoint, budget).await.err();
        assert_eq!(
            refused.as_ref().and_then(startup),
            Some((DatabaseStartupPhase::Acquire, Some(reason)))
        );
        assert!(started.elapsed() >= budget, "{reason:?}");
    }
    assert!(refusing.asked() >= 2 && wrong.asked() >= 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_credential_that_becomes_usable_within_the_budget_opens_the_runtime() {
    let database = database().await;
    let source = Counted::new(database.password());
    source.refuse();
    let recovering = async {
        eventually("a refusal", || async { source.asked() >= 1 }).await;
        source.offer(Password::new("wrong"));
        let asked = source.asked();
        eventually("a wrong password being offered", || async {
            source.asked() > asked
        })
        .await;
        source.offer(database.password());
    };
    let (runtime, ()) = tokio::join!(
        open(database.endpoint_with(source.clone()).max_size(1)),
        recovering
    );
    let runtime = runtime.unwrap();
    runtime.login_source().lease(None).await.unwrap();
    assert!(source.asked() >= 3);
}
