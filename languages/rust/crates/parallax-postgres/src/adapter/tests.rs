use std::error::Error;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener};
use std::num::NonZeroUsize;
use std::thread;

use parallax_core::{
    ConfigurationError, ConnectionAcquisitionReason, DatabaseAdapter, DatabaseStartupPhase,
    Password, PortError, ResourceReportSink,
};

use super::PostgresAdapter;
use crate::{PostgresEndpoint, RootCertificates};

/// A root certificate, whose key was never kept.
const ROOT: &str = "\
-----BEGIN CERTIFICATE-----
MIIBjjCCATWgAwIBAgIUG87XG9FDG8iNLhzfiDPo7GtgJRwwCgYIKoZIzj0EAwIw
HTEbMBkGA1UEAwwSUGFyYWxsYXggdGVzdCByb290MB4XDTI2MTIyMTA3NTY0MVoX
DTM2MTIxODA3NTY0MVowHTEbMBkGA1UEAwwSUGFyYWxsYXggdGVzdCByb290MFkw
EwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEA7mFQ1R+iB3m6lRsy0FhgMvMjRNaNioQ
tAG6RBiU4M84w/jhcH13tBxjKY0TsG7ZkqQM1cfDr+IK8Dj+sHKDg6NTMFEwHQYD
VR0OBBYEFOByakvZd+SA4BfK4LBUH3NCDI+hMB8GA1UdIwQYMBaAFOByakvZd+SA
4BfK4LBUH3NCDI+hMA8GA1UdEwEB/wQFMAMBAf8wCgYIKoZIzj0EAwIDRwAwRAIg
Yx40T9bia5JBvYv5+WIGaayCM3w/SsGxdt7bR3nFg6MCIE2Ami6FYpm4XhkKCqmi
VzcApG6X8HCGE4w3sICOAYo3
-----END CERTIFICATE-----
";

fn endpoint(conninfo: &str) -> PostgresEndpoint {
    PostgresEndpoint::new(conninfo, Password::new("secret"))
}

fn unreachable() -> PostgresEndpoint {
    endpoint("host=127.0.0.1 port=1 user=nobody dbname=nothing")
}

async fn refusal(endpoint: PostgresEndpoint) -> Option<PortError> {
    PostgresAdapter::builder(endpoint)
        .build()
        .open(NonZeroUsize::MIN, ResourceReportSink::inert())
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

fn trusting(conninfo: &str) -> PostgresEndpoint {
    endpoint(conninfo).root_certificates(RootCertificates::from_pem(ROOT.as_bytes()).unwrap())
}

/// The address of a server that agrees to TLS on its one connection, says
/// `handshake` and closes it.
fn agreeing_to_tls(handshake: &'static [u8]) -> String {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        let (mut client, _) = listener.accept().unwrap();
        client.read_exact(&mut [0; 8]).unwrap();
        client.write_all(b"S").unwrap();
        client.write_all(handshake).unwrap();
        // The client's greeting is read, so that closing resets nothing.
        assert_ne!(client.read(&mut [0; 4096]).unwrap(), 0);
    });
    format!("host=127.0.0.1 port={port} user=nobody dbname=nothing")
}

#[tokio::test]
async fn a_handshake_broken_off_is_an_outage_and_one_gone_wrong_is_a_refusal() {
    for (handshake, reason) in [
        (b"".as_slice(), ConnectionAcquisitionReason::Unavailable),
        (
            b"no handshake",
            ConnectionAcquisitionReason::PreparationFailed,
        ),
    ] {
        let refused = refusal(trusting(&agreeing_to_tls(handshake)).min_size(0)).await;
        assert_eq!(
            unready(refused.as_ref()),
            Some((DatabaseStartupPhase::Acquire, reason))
        );
    }
}

/// Where readiness stopped and why, for a startup failure an acquisition
/// caused before any connection was taken.
fn unready(
    refused: Option<&PortError>,
) -> Option<(DatabaseStartupPhase, ConnectionAcquisitionReason)> {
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
        Some((
            DatabaseStartupPhase::Acquire,
            ConnectionAcquisitionReason::Unavailable
        ))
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
