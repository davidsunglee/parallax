use std::error::Error;
use std::time::Duration;

use parallax_core::{
    AcquisitionReason, ConfigurationError, DatabaseAdapter, Password, PortError, StartupPhase,
};

use super::PostgresAdapter;
use crate::PostgresEndpoint;

fn endpoint(conninfo: &str) -> PostgresEndpoint {
    PostgresEndpoint::new(conninfo, Password::new("secret"))
}

fn unreachable() -> PostgresEndpoint {
    endpoint("host=127.0.0.1 port=1 user=nobody dbname=nothing")
}

async fn refusal(endpoint: PostgresEndpoint) -> Option<PortError> {
    PostgresAdapter::builder(endpoint)
        .build()
        .open()
        .await
        .err()
}

fn configuration(error: Option<&PortError>) -> Option<ConfigurationError> {
    match error {
        Some(PortError::Configuration(error)) => Some(*error),
        _ => None,
    }
}

#[tokio::test]
async fn open_refuses_a_connection_string_carrying_a_password() {
    let refused = refusal(endpoint("host=127.0.0.1 port=1 password=leaked")).await;
    assert_eq!(
        configuration(refused.as_ref()),
        Some(ConfigurationError::new(
            "a connection string must not carry a password: pass it as the endpoint's credential"
        ))
    );
}

#[tokio::test]
async fn open_refuses_an_unreadable_connection_string() {
    let refused = refusal(endpoint("host='unterminated")).await;
    assert_eq!(
        configuration(refused.as_ref()),
        Some(ConfigurationError::new(
            "the connection string cannot be read"
        ))
    );
}

#[tokio::test]
async fn open_refuses_inconsistent_pool_options() {
    let mut refused = Vec::new();
    for endpoint in [
        unreachable().max_size(0),
        unreachable().max_size(2).min_size(3),
        unreachable().max_lifetime(Duration::ZERO),
        unreachable().idle_timeout(Duration::ZERO),
    ] {
        refused.push(configuration(refusal(endpoint).await.as_ref()));
    }
    assert_eq!(
        refused,
        [
            Some(ConfigurationError::new("max_size must be at least 1")),
            Some(ConfigurationError::new("min_size must not exceed max_size")),
            Some(ConfigurationError::new("max_lifetime must be positive")),
            Some(ConfigurationError::new("idle_timeout must be positive")),
        ]
    );
}

#[tokio::test]
async fn open_refuses_a_zero_acquisition_budget() {
    let refused = PostgresAdapter::builder(unreachable())
        .acquire_timeout(Duration::ZERO)
        .build()
        .open()
        .await
        .err();
    assert_eq!(
        configuration(refused.as_ref()),
        Some(ConfigurationError::new("acquire_timeout must be positive"))
    );
    assert_eq!(
        refused.map(|error| error.to_string()).as_deref(),
        Some("the database configuration is invalid: acquire_timeout must be positive")
    );
}

/// Where readiness stopped and why, for a startup failure an acquisition
/// caused before any connection was taken.
fn unready(refused: Option<&PortError>) -> Option<(StartupPhase, AcquisitionReason)> {
    match refused {
        Some(PortError::Startup(startup)) => match startup.cause() {
            PortError::Acquisition(error) if startup.release().is_none() => {
                Some((startup.phase(), error.reason()))
            }
            _ => None,
        },
        _ => None,
    }
}

#[tokio::test]
async fn an_unreachable_server_fails_readiness_as_unavailable() {
    let refused = refusal(unreachable()).await;
    assert_eq!(
        unready(refused.as_ref()),
        Some((StartupPhase::Acquire, AcquisitionReason::Unavailable))
    );
    let cause = refused
        .as_ref()
        .and_then(Error::source)
        .map(ToString::to_string);
    assert_eq!(
        cause.as_deref(),
        Some("no connection was acquired: the server is unavailable")
    );
}

#[tokio::test]
async fn a_minimum_of_zero_and_a_queue_of_zero_are_accepted() {
    let refused = refusal(unreachable().min_size(0).max_waiting(0)).await;
    assert_eq!(
        unready(refused.as_ref()),
        Some((StartupPhase::Acquire, AcquisitionReason::Unavailable))
    );
}

#[test]
fn the_adapter_declares_its_dialect() {
    let adapter = PostgresAdapter::builder(endpoint("host=127.0.0.1")).build();
    assert_eq!(adapter.dialect().name(), "postgres");
}
