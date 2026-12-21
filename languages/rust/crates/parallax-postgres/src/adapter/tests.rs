use std::error::Error;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener};
use std::num::NonZeroUsize;
use std::thread;

use parallax_core::{
    AcquisitionReason, ConfigurationError, DatabaseAdapter, Password, PortError, StartupPhase,
};

use super::PostgresAdapter;
use crate::tls::tests::ROOT;
use crate::{PostgresEndpoint, RootCertificates};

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

fn trusting(conninfo: &str) -> PostgresEndpoint {
    endpoint(conninfo).root_certificates(RootCertificates::from_pem(ROOT.as_bytes()).unwrap())
}

#[tokio::test]
async fn open_refuses_an_sslmode_that_contradicts_the_root_certificates() {
    let [disabling, requiring] = [
        "sslmode=disable refuses the TLS that the endpoint's root_certificates require",
        "TLS needs the endpoint's root_certificates, which verify its server",
    ]
    .map(ConfigurationError::new);
    for (sslmode, trusted, untrusted) in [
        ("", None, None),
        ("sslmode=prefer", None, None),
        ("sslmode=require", None, Some(requiring)),
        ("sslmode=disable", Some(disabling), None),
    ] {
        let conninfo = format!("host=127.0.0.1 port=1 user=nobody dbname=nothing {sslmode}");
        for (endpoint, expected) in [
            (trusting(&conninfo), trusted),
            (endpoint(&conninfo), untrusted),
        ] {
            let refused = refusal(endpoint).await;
            assert_eq!(configuration(refused.as_ref()), expected, "{sslmode}");
            assert_eq!(unready(refused.as_ref()).is_some(), expected.is_none());
        }
    }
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
        (b"".as_slice(), AcquisitionReason::Unavailable),
        (b"no handshake", AcquisitionReason::PreparationFailed),
    ] {
        let refused = refusal(trusting(&agreeing_to_tls(handshake)).min_size(0)).await;
        assert_eq!(
            unready(refused.as_ref()),
            Some((StartupPhase::Acquire, reason))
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
