use std::iter;

use parallax_core::AcquisitionReason;
use tokio::io::{AsyncReadExt, AsyncWriteExt, duplex};
use tokio_postgres::config::SslMode;
use tokio_postgres::types::Type;
use tokio_postgres::{Client, Config, NoTls};

use super::{ends_session, refusal_reason};

/// One message of the server's, as the wire carries it.
pub(super) fn message(tag: u8, body: &[u8]) -> Vec<u8> {
    let length = u32::try_from(body.len() + 4).unwrap();
    [&[tag], &length.to_be_bytes()[..], body].concat()
}

/// The server's report that it is ready for the next request.
pub(super) fn ready() -> Vec<u8> {
    message(b'Z', b"I")
}

/// The server's answer to a preparation of a statement with one `parameter`.
pub(super) fn prepared(parameter: &Type) -> Vec<u8> {
    let described = [&1_u16.to_be_bytes()[..], &parameter.oid().to_be_bytes()].concat();
    [
        message(b'1', &[]),
        message(b't', &described),
        message(b'n', &[]),
        ready(),
    ]
    .concat()
}

/// The server's report of a failure whose severity reads `localized` in its
/// own language and `severity` in every one.
pub(super) fn failure(localized: &str, severity: &str) -> Vec<u8> {
    reported(&format!("S{localized}\0V{severity}\0CXX000\0"))
}

/// The server's report of a failure with these fields.
pub(super) fn reported(fields: &str) -> Vec<u8> {
    message(b'E', format!("{fields}Mscripted\0\0").as_bytes())
}

/// A client of a server that answers each request with the next of `answers`,
/// and hangs up after the last.
pub(super) async fn client_answered(answers: impl IntoIterator<Item = Vec<u8>>) -> Client {
    let greeting = [message(b'R', &[0; 4]), ready()].concat();
    let answers: Vec<_> = iter::once(greeting).chain(answers).collect();
    let (near, mut server) = duplex(4096);
    tokio::spawn(async move {
        let mut request = [0; 4096];
        for answer in answers {
            let received = server.read(&mut request).await.unwrap();
            assert_ne!(received, 0, "the client hung up before it was answered");
            server.write_all(&answer).await.unwrap();
        }
    });
    let mut config = Config::new();
    config.user("scripted").ssl_mode(SslMode::Disable);
    let (client, connection) = config.connect_raw(near, NoTls).await.unwrap();
    tokio::spawn(connection);
    client
}

#[tokio::test]
async fn a_failure_ends_its_session_by_the_severity_no_language_changes() {
    let mut ending = Vec::new();
    for (localized, severity) in [
        ("致命错误", "FATAL"),
        ("PÁNICO", "PANIC"),
        ("FATAL", "ERROR"),
    ] {
        let client = client_answered([failure(localized, severity)]).await;
        let error = client.batch_execute("select 1").await.unwrap_err();
        assert!(error.as_db_error().is_some(), "{error:?}");
        ending.push(ends_session(&error));
    }
    assert_eq!(ending, [true, true, false]);
}

#[tokio::test]
async fn a_closed_connection_has_ended_its_session() {
    let client = client_answered([]).await;
    let error = client.batch_execute("select 1").await.unwrap_err();
    assert!(ends_session(&error), "{error:?}");
}

#[test]
fn a_refusal_is_classified_by_its_sqlstate_class() {
    let classified: Vec<_> = [
        (Some("08006"), false),
        (Some("57P03"), false),
        (Some("53300"), false),
        (Some("28P01"), false),
        (Some("28000"), false),
        (Some("3D000"), false),
        (Some("53200"), false),
    ]
    .into_iter()
    .map(|(sqlstate, unreached)| refusal_reason(sqlstate, unreached))
    .collect();
    assert_eq!(
        classified,
        [
            AcquisitionReason::Unavailable,
            AcquisitionReason::Unavailable,
            AcquisitionReason::Unavailable,
            AcquisitionReason::AuthenticationRefused,
            AcquisitionReason::AuthenticationRefused,
            AcquisitionReason::PreparationFailed,
            AcquisitionReason::PreparationFailed,
        ]
    );
}

#[test]
fn a_refusal_without_a_sqlstate_is_classified_by_whether_a_socket_was_reached() {
    assert_eq!(
        [refusal_reason(None, true), refusal_reason(None, false)],
        [
            AcquisitionReason::Unavailable,
            AcquisitionReason::PreparationFailed
        ]
    );
}
