mod common;

use std::error::Error;
use std::time::Duration;

use common::{Counted, Delayed, acquisition_reason, column, database, open, open_within};
use parallax_core::{AcquisitionReason, NeutralType, Password, PortError, StartupPhase, Value};

fn startup(error: &PortError) -> Option<(StartupPhase, Option<AcquisitionReason>)> {
    match error {
        PortError::Startup(startup) => Some((startup.phase(), acquisition_reason(startup.cause()))),
        _ => None,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_credential_source_is_asked_once_per_physical_connection() {
    let database = database().await;
    let source = Counted::new(database.password());
    let runtime = open(database.endpoint_with(source.clone()).min_size(1))
        .await
        .unwrap();
    let first = runtime.login_source().acquire(None).await.unwrap();
    let second = runtime.login_source().acquire(None).await.unwrap();
    first.release().await;
    let third = runtime.login_source().acquire(None).await.unwrap();
    assert_eq!(source.asked(), 2);
    drop((second, third));
}

#[tokio::test(flavor = "multi_thread")]
async fn driver_managed_credentials_authenticate_a_trusted_login() {
    let database = database().await;
    let runtime = open(database.driver_managed_endpoint()).await.unwrap();
    assert_eq!(&*runtime.login_identity(), "parallax_driver_managed");
    let lease = runtime.login_source().acquire(None).await.unwrap();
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
async fn a_refusing_credential_source_fails_readiness() {
    let database = database().await;
    let source = Counted::new(database.password());
    source.refuse();
    let refused = open(database.endpoint_with(source)).await.err();
    assert_eq!(
        refused.as_ref().and_then(startup),
        Some((
            StartupPhase::Acquire,
            Some(AcquisitionReason::CredentialsRefused)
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
            "the database did not become ready while acquiring a connection",
            "no connection was acquired: no credential was produced",
            "the credential source produced no credential",
            "the vault refused",
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wrong_password_fails_readiness_as_refused_authentication() {
    let database = database().await;
    let refused = open(database.endpoint_with(Password::new("wrong")))
        .await
        .err();
    assert_eq!(
        refused.as_ref().and_then(startup),
        Some((
            StartupPhase::Acquire,
            Some(AcquisitionReason::AuthenticationRefused)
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
}

#[tokio::test(flavor = "multi_thread")]
async fn a_missing_database_fails_readiness_as_failed_preparation() {
    let database = database().await;
    let refused = open(database.missing_database_endpoint()).await.err();
    assert_eq!(
        refused.as_ref().and_then(startup),
        Some((
            StartupPhase::Acquire,
            Some(AcquisitionReason::PreparationFailed)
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
        Some((StartupPhase::Acquire, Some(AcquisitionReason::Timeout)))
    );
}
