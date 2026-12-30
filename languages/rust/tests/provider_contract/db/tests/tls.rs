//! Verified TLS on one endpoint at a time, read off the server and off what a
//! relay in front of it carried.

mod common;

use std::error::Error as _;
use std::time::Duration;

use common::{
    Counted, ON_THE_READER, RETURNED, TLS_REQUESTED, WriterLeases, acquisition_reason, column,
    configuration, database, ended, ended_on_the_reader, eventually, invalidated, lease_on, open,
    open_deferring, open_routes, released, served, statement, told,
};
use parallax_core::{
    CleanupCode, ConfigurationError, ConnectionAcquisitionReason, DatabaseStartupPhase, ErrorKind,
    NeutralType, PortConnection, PortError, ReadPolicy, Route, Value,
};
use parallax_fixture_db::{
    CertificateAuthorities, Opening, PINNED_POSTGRES, SERVER_NAME, TestDatabase, provisioner,
};
use parallax_postgres::{PostgresEndpoint, RootCertificates};
use tokio::time::timeout;

const KEY: &str = "\
-----BEGIN PRIVATE KEY-----
AAAA
-----END PRIVATE KEY-----
";

/// A name the server's certificate is not for.
const OTHER_NAME: &str = "other.parallax.test";

async fn authorities() -> CertificateAuthorities {
    provisioner()
        .certificate_authorities(&PINNED_POSTGRES)
        .await
}

fn trust(pem: &str) -> RootCertificates {
    RootCertificates::from_pem(pem.as_bytes()).unwrap()
}

/// `route`'s endpoint, which calls the server by its certificate's name.
fn named(database: &TestDatabase, route: Route) -> PostgresEndpoint {
    database.named_endpoint(route, &[(SERVER_NAME, None)], database.password())
}

/// Whether the server says `lease`'s session is encrypted.
async fn encrypted(lease: &dyn PortConnection) -> bool {
    let sql = "select ssl from pg_stat_ssl where pid = pg_backend_pid()";
    let answered = column(lease, sql, [], NeutralType::Boolean).await.unwrap();
    answered == [Value::Boolean(true)]
}

/// The route whose readiness failed for want of a connection, why, and what the
/// driver said of it.
fn unready(refused: Option<&PortError>) -> (Route, Option<ConnectionAcquisitionReason>, String) {
    let Some(PortError::Startup(startup)) = refused else {
        panic!("the runtime is not ready, not {refused:?}");
    };
    assert_eq!(startup.phase(), DatabaseStartupPhase::Acquire);
    let driver = startup.cause().source().map(ToString::to_string);
    (
        startup.route(),
        acquisition_reason(startup.cause()),
        driver.unwrap_or_default(),
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn each_endpoint_s_own_certificates_put_its_connections_on_tls() {
    let (database, authorities) = (database().await, authorities().await);
    let trusted = trust(&authorities.server);
    for encrypting in [Route::Writer, Route::Reader] {
        let [writer, reader] = [Route::Writer, Route::Reader].map(|route| {
            let endpoint = named(&database, route);
            if route == encrypting {
                endpoint.root_certificates(trusted.clone())
            } else {
                endpoint
            }
        });
        let runtime = open_routes(writer, reader).await.unwrap();
        for route in [Route::Writer, Route::Reader] {
            let lease = lease_on(runtime.as_ref(), route).await.unwrap();
            assert_eq!(encrypted(lease.as_ref()).await, route == encrypting);
        }
        let reservation = runtime.acquire_for_reservation().await.unwrap();
        assert_eq!(
            encrypted(reservation.as_ref()).await,
            encrypting == Route::Writer,
            "reservations run on the writer's endpoint"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn any_certificate_of_a_bundle_may_have_signed_the_server_s() {
    let (database, authorities) = (database().await, authorities().await);
    let bundle = format!(
        "The roots of two regions\n{}{KEY}\nand another\n{}",
        authorities.unrelated, authorities.server
    );
    let trusted = trust(&bundle);
    assert_eq!(format!("{trusted:?}"), "RootCertificates(..)");
    let endpoint = named(&database, Route::Writer).root_certificates(trusted);
    let runtime = open(endpoint).await.unwrap();
    let lease = lease_on(runtime.as_ref(), Route::Writer).await.unwrap();
    assert!(encrypted(lease.as_ref()).await);
}

/// How `pem` is refused: as an error of a kind, by its code, in a text.
fn unread(pem: &str) -> (ErrorKind, &'static str, String) {
    let refused = RootCertificates::from_pem(pem.as_bytes()).unwrap_err();
    (refused.kind(), refused.code(), refused.to_string())
}

#[test]
fn a_bundle_without_a_certificate_is_refused() {
    for pem in ["", "roots.pem", KEY] {
        let (kind, code, text) = unread(pem);
        assert_eq!(
            (kind, code),
            (ErrorKind::Usage, "database-configuration-invalid")
        );
        assert!(text.contains("hold no certificate"), "{text}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bundle_with_one_certificate_that_cannot_be_read_is_refused_whole() {
    let root = authorities().await.server;
    let cut_short = root
        .trim_end()
        .trim_end_matches("-----END CERTIFICATE-----");
    let no_certificate = KEY.replace("PRIVATE KEY", "CERTIFICATE");
    let not_base64 = no_certificate.replace("AAAA", "****");
    for malformed in [cut_short, &no_certificate, &not_base64] {
        let (kind, code, text) = unread(&format!("{root}\n{malformed}"));
        assert_eq!(
            (kind, code),
            (ErrorKind::Usage, "database-configuration-invalid")
        );
        assert!(text.contains("cannot be read"), "{text}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_sslmode_that_contradicts_the_root_certificates_is_refused() {
    let (database, authorities) = (database().await, authorities().await);
    let trusted = trust(&authorities.server);
    let [disabling, requiring] = [
        "sslmode=disable refuses the TLS that the endpoint's root_certificates require",
        "TLS needs the endpoint's root_certificates, which verify its server",
    ]
    .map(|reason| Err(Some(ConfigurationError::new(reason))));
    for (sslmode, with_roots, without) in [
        ("", Ok(true), Ok(false)),
        ("sslmode=prefer", Ok(true), Ok(false)),
        ("sslmode=require", Ok(true), requiring),
        ("sslmode=disable", disabling, Ok(false)),
    ] {
        let endpoint = database.endpoint_stating(sslmode);
        for (endpoint, expected) in [
            (
                endpoint.clone().root_certificates(trusted.clone()),
                with_roots,
            ),
            (endpoint, without),
        ] {
            let opened = match open(endpoint).await {
                Ok(runtime) => {
                    let lease = lease_on(runtime.as_ref(), Route::Writer).await.unwrap();
                    Ok(encrypted(lease.as_ref()).await)
                }
                Err(refused) => Err(configuration(Some(&refused))),
            };
            assert_eq!(opened, expected, "{sslmode}");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_endpoint_that_opens_its_connections_with_tls_is_verified_alike() {
    let (database, authorities) = (database().await, authorities().await);
    let direct = |pem| {
        let endpoint = database
            .endpoint_stating("sslnegotiation=direct")
            .min_size(0);
        open(endpoint.root_certificates(trust(pem)))
    };
    let runtime = direct(&authorities.server).await.unwrap();
    let lease = lease_on(runtime.as_ref(), Route::Writer).await.unwrap();
    assert!(encrypted(lease.as_ref()).await);
    let (_, reason, told) = unready(direct(&authorities.unrelated).await.err().as_ref());
    assert_eq!(reason, Some(ConnectionAcquisitionReason::PreparationFailed));
    assert!(told.contains("UnknownIssuer"), "{told}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_no_root_vouches_for_under_its_host_name_is_refused() {
    let (database, authorities) = (database().await, authorities().await);
    let called =
        |name| database.named_endpoint(Route::Writer, &[(name, None)], database.password());
    for (endpoint, authority, refusal) in [
        (called(SERVER_NAME), &authorities.unrelated, "UnknownIssuer"),
        (
            called(OTHER_NAME),
            &authorities.server,
            "not valid for name",
        ),
        (called("no..name"), &authorities.server, "invalid dns name"),
        (
            database.endpoint(),
            &authorities.server,
            "not valid for name",
        ),
    ] {
        let endpoint = endpoint.min_size(0).root_certificates(trust(authority));
        let (route, reason, told) = unready(open(endpoint).await.err().as_ref());
        assert_eq!(
            (route, reason),
            (
                Route::Writer,
                Some(ConnectionAcquisitionReason::PreparationFailed)
            ),
            "{told}"
        );
        assert!(told.contains(refusal), "{told}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reader_that_cannot_be_verified_fails_the_open_even_deferred() {
    let (database, authorities) = (database().await, authorities().await);
    let endpoints = || {
        [
            (Route::Writer, &authorities.server),
            (Route::Reader, &authorities.unrelated),
        ]
        .map(|(route, authority)| {
            named(&database, route)
                .min_size(0)
                .root_certificates(trust(authority))
        })
    };
    let [writer, reader] = endpoints();
    let required = open_routes(writer, reader).await.err();
    let [writer, reader] = endpoints();
    let deferred = open_deferring(writer, reader, Duration::from_secs(10)).await;
    for refused in [required, deferred.err()] {
        let (route, reason, told) = unready(refused.as_ref());
        assert_eq!(
            (route, reason),
            (
                Route::Reader,
                Some(ConnectionAcquisitionReason::PreparationFailed)
            )
        );
        assert!(told.contains("UnknownIssuer"), "{told}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reader_that_can_no_longer_be_verified_does_not_send_its_reads_to_the_writer() {
    let (database, authorities) = (database().await, authorities().await);
    let relay = database.relay().await;
    let (verified, unverified) = ((SERVER_NAME, Some(&relay)), (OTHER_NAME, None));
    for servers in [[verified, unverified], [unverified, verified]] {
        let reader = database.named_endpoint(Route::Reader, &servers, database.password());
        let runtime = open_routes(
            database.endpoint(),
            reader
                .min_size(0)
                .root_certificates(trust(&authorities.server)),
        )
        .await
        .unwrap();
        let source = runtime.login_source();
        let held = source.acquire(ReadPolicy::ReaderPreferred, None).await;
        let held = held.unwrap();
        assert_eq!(held.selection, ON_THE_READER);

        relay.refuse();
        let preferred = source.acquire(ReadPolicy::ReaderPreferred, None).await;
        assert_eq!(
            ended_on_the_reader(preferred),
            Some(ConnectionAcquisitionReason::PreparationFailed)
        );
        let only = source.acquire(ReadPolicy::ReaderOnly, None).await;
        let refused = only.err().unwrap();
        assert_eq!(
            ended(&refused),
            (
                Route::Reader,
                Some(ConnectionAcquisitionReason::PreparationFailed),
                None
            )
        );
        assert!(told(&refused).contains("not valid for name"));

        relay.resume();
        let (selection, _) = served(source.acquire(ReadPolicy::ReaderPreferred, None).await).await;
        assert_eq!(selection, ON_THE_READER);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reader_refused_at_one_address_is_not_deferred_for_an_outage_at_the_next() {
    let (database, authorities) = (database().await, authorities().await);
    let relay = database.relay().await;
    let refused = async |name, refusal| {
        let servers = [(name, None), (SERVER_NAME, Some(&relay))];
        let reader = database
            .named_endpoint(Route::Reader, &servers, database.password())
            .min_size(0)
            .root_certificates(trust(&authorities.server));
        let opened = open_deferring(database.endpoint(), reader, Duration::from_secs(2)).await;
        let (route, reason, told) = unready(opened.err().as_ref());
        assert_eq!(
            (route, reason),
            (
                Route::Reader,
                Some(ConnectionAcquisitionReason::PreparationFailed)
            )
        );
        assert!(told.contains(refusal), "{told}");
    };
    for (name, refusal) in [
        (OTHER_NAME, "not valid for name"),
        ("", "no host name to verify"),
    ] {
        relay.refuse();
        refused(name, refusal).await;
        relay.resume();
        relay.stall_at(TLS_REQUESTED);
        refused(name, refusal).await;
        relay.stalled().await;
        relay.resume();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_abandoned_statement_is_cancelled_over_tls_and_without_a_credential() {
    let (database, authorities) = (database().await, authorities().await);
    let relay = database.relay().await;
    let source = Counted::new(database.password());
    let endpoint = database
        .named_endpoint(
            Route::Writer,
            &[(SERVER_NAME, Some(&relay))],
            source.clone(),
        )
        .min_size(0)
        .root_certificates(trust(&authorities.server));
    let runtime = open(endpoint).await.unwrap();
    let lease = runtime.login_source().lease(None).await.unwrap();
    let abandoned = timeout(
        Duration::from_millis(100),
        lease.execute_rows(&statement("select pg_sleep(30)", [])),
    )
    .await;
    assert!(abandoned.is_err());
    assert_eq!(relay.openings(), [Opening::Tls]);
    assert_eq!(
        released(lease.release()).await,
        invalidated(CleanupCode::Suspect)
    );
    eventually("the abandoned statement stopping", || async {
        database.sessions().await == 0
    })
    .await;
    assert_eq!(relay.openings(), [Opening::Tls, Opening::Tls]);
    assert_eq!(source.asked(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_that_ends_under_tls_is_told_apart_from_a_failed_statement() {
    let (database, authorities) = (database().await, authorities().await);
    let endpoint = named(&database, Route::Writer).root_certificates(trust(&authorities.server));
    let runtime = open(endpoint).await.unwrap();
    let lease = runtime.login_source().lease(None).await.unwrap();
    let refused = lease.execute_rows(&statement("select 1 / 0", [])).await;
    assert!(refused.is_err());
    assert_eq!(released(lease.release()).await, RETURNED);
    let lease = runtime.login_source().lease(None).await.unwrap();
    database.terminate_sessions().await;
    let failure = lease.execute_rows(&statement("select 1", [])).await;
    assert!(failure.is_err());
    assert_eq!(
        released(lease.release()).await,
        invalidated(CleanupCode::StateUnreadable)
    );
}
