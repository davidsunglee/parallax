use std::error::Error;
use std::num::NonZeroUsize;

use parallax_core::{
    AcquisitionReason, CellError, ConfigurationError, DatabaseAdapter, NativeCell, NeutralType,
    Password, PortError, ResultSet, ResultSetRow, StartupPhase, TemporalBound, Value,
};

use super::{PostgresAdapter, probed_login};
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

/// Rows of a probed value and a login, as a server could answer them.
struct Probed(Vec<Answer>);

struct Answer(i64, &'static str);

impl ResultSet for Probed {
    fn len(&self) -> usize {
        self.0.len()
    }

    fn row(&self, index: usize) -> &dyn ResultSetRow {
        &self.0[index]
    }
}

impl ResultSetRow for Answer {
    fn width(&self) -> usize {
        2
    }

    fn value(&self, column: usize, _: NeutralType) -> Result<Value, CellError> {
        Ok(match column {
            0 => Value::Int64(self.0),
            _ => Value::String(self.1.to_owned()),
        })
    }

    fn temporal_bound(&self, _: usize) -> Result<Option<TemporalBound>, CellError> {
        unreachable!("the probe reads no axis end")
    }

    fn json(&self, _: usize) -> Result<Option<&str>, CellError> {
        unreachable!("the probe reads no document")
    }

    fn native(&self, _: usize) -> Option<NativeCell> {
        unreachable!("the probe reads no undecoded cell")
    }
}

#[test]
fn a_login_is_captured_only_beside_the_value_the_probe_bound() {
    let captured = probed_login(&Probed(vec![Answer(1, "app")])).unwrap();
    assert_eq!(&*captured, "app");
    for answered in [
        vec![Answer(2, "app")],
        Vec::new(),
        vec![Answer(1, "app"), Answer(1, "app")],
    ] {
        let refused = probed_login(&Probed(answered)).unwrap_err();
        assert!(
            refused.to_string().contains("a different value back"),
            "{refused}"
        );
    }
}
