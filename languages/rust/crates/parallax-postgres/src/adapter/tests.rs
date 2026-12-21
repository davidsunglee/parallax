use std::error::Error;
use std::num::NonZeroUsize;

use parallax_core::{
    AcquisitionReason, ConfigurationError, DatabaseAdapter, Password, PortError, StartupPhase,
};

use super::{PostgresAdapter, ReaderStartup};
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
        .open(NonZeroUsize::MIN)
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
async fn open_refuses_a_reader_s_startup_without_a_reader() {
    for startup in [ReaderStartup::Required, ReaderStartup::Deferrable] {
        let refused = PostgresAdapter::builder(unreachable())
            .reader_startup(startup)
            .build()
            .open(NonZeroUsize::MIN)
            .await
            .err();
        assert_eq!(
            configuration(refused.as_ref()),
            Some(ConfigurationError::new(
                "reader_startup states how a reader starts, and the adapter has none"
            ))
        );
    }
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
