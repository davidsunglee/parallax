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

async fn refusal(adapter: PostgresAdapter) -> Option<PortError> {
    adapter.open().await.err()
}

fn configuration(error: Option<&PortError>) -> Option<ConfigurationError> {
    match error {
        Some(PortError::Configuration(error)) => Some(*error),
        _ => None,
    }
}

#[tokio::test]
async fn open_refuses_a_connection_string_carrying_a_password() {
    let refused = refusal(
        PostgresAdapter::builder(endpoint("host=127.0.0.1 port=1 password=leaked")).build(),
    )
    .await;
    assert_eq!(
        configuration(refused.as_ref()),
        Some(ConfigurationError::new(
            "a connection string must not carry a password: pass it as the endpoint's credential"
        ))
    );
}

#[tokio::test]
async fn open_refuses_inconsistent_pool_options() {
    let refused =
        refusal(PostgresAdapter::builder(endpoint("host=127.0.0.1 port=1").max_size(0)).build())
            .await;
    assert_eq!(
        configuration(refused.as_ref()),
        Some(ConfigurationError::new("max_size must be at least 1"))
    );
}

#[tokio::test]
async fn open_refuses_a_zero_acquisition_budget() {
    let refused = refusal(
        PostgresAdapter::builder(endpoint("host=127.0.0.1 port=1"))
            .acquire_timeout(Duration::ZERO)
            .build(),
    )
    .await;
    assert_eq!(
        configuration(refused.as_ref()),
        Some(ConfigurationError::new("acquire_timeout must be positive"))
    );
    assert_eq!(
        refused.map(|error| error.to_string()).as_deref(),
        Some("the database configuration is invalid: acquire_timeout must be positive")
    );
}

#[tokio::test]
async fn an_unreachable_server_fails_readiness_as_unavailable() {
    let refused = refusal(
        PostgresAdapter::builder(endpoint("host=127.0.0.1 port=1 user=nobody dbname=nothing"))
            .build(),
    )
    .await;
    let observed = match &refused {
        Some(PortError::Startup(startup)) => match startup.cause() {
            PortError::Acquisition(error) => {
                Some((startup.phase(), error.reason(), startup.release()))
            }
            _ => None,
        },
        _ => None,
    };
    assert_eq!(
        observed,
        Some((StartupPhase::Acquire, AcquisitionReason::Unavailable, None))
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

#[test]
fn the_adapter_declares_its_dialect() {
    let adapter = PostgresAdapter::builder(endpoint("host=127.0.0.1")).build();
    assert_eq!(adapter.dialect().name(), "postgres");
}
