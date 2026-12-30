//! The adapter over a primary and a standby in recovery, read off the servers
//! themselves: where each lease lands, and what a standby refuses.

mod common;

use std::future::ready;
use std::mem;
use std::time::Duration;

use common::{
    TLS_REQUESTED, acquisition_reason, column, ended_on_the_reader, finished, lease_on, only, open,
    open_deferring, open_routes, statement, told,
};
use parallax_core::{
    AccessMode, ConnectionAcquisitionReason, ConnectionSource, DatabaseError, DatabasePort,
    IsolationLevel, NeutralType, PortConnection, PortError, ReadPolicy, Route, TransactionEnd,
    TransactionMode, Value,
};
use parallax_fixture_db::{
    APPLICATION_LOGIN, DEFAULT_ROLE, PINNED_POSTGRES, ReplicationPair, SERVER_NAME, TENANT_ROLE,
    provisioner,
};
use parallax_postgres::{PostgresRole, RootCertificates};
use tokio::time::timeout;

const POLICIES: [ReadPolicy; 3] = [
    ReadPolicy::WriterOnly,
    ReadPolicy::ReaderOnly,
    ReadPolicy::ReaderPreferred,
];

/// A pair whose database holds a table `entry` with one row, which every role
/// may read and write.
async fn pair() -> ReplicationPair {
    let pair = provisioner().replicate(&PINNED_POSTGRES).await;
    pair.primary()
        .query("create table entry (id bigint primary key); insert into entry values (1)")
        .await;
    for role in [DEFAULT_ROLE, TENANT_ROLE] {
        pair.primary().grant_tables("public", role).await;
    }
    pair
}

/// A runtime that writes to the primary, waiting for no standby, and reads
/// from the standby.
async fn open_pair(pair: &ReplicationPair) -> Box<dyn DatabasePort> {
    open_routes(pair.unwaiting_endpoint(), pair.standby_endpoint())
        .await
        .unwrap()
}

/// Whether `lease`'s server is in recovery, then the login and the role its
/// session runs as.
async fn server(lease: &dyn PortConnection) -> [Value; 3] {
    let identity =
        "select pg_is_in_recovery(), cast(session_user as text), cast(current_user as text)";
    let rows = lease.execute_rows(&statement(identity, [])).await.unwrap();
    let row = rows.row(0);
    [
        row.value(0, NeutralType::Boolean).unwrap(),
        row.value(1, NeutralType::String).unwrap(),
        row.value(2, NeutralType::String).unwrap(),
    ]
}

/// The entries a lease of `policy` sees.
async fn entries(source: &dyn ConnectionSource, policy: ReadPolicy) -> Vec<Value> {
    let lease = source.acquire(policy, None).await.unwrap().connection;
    let sql = "select id from entry order by id";
    column(lease.as_ref(), sql, [], NeutralType::Int64)
        .await
        .unwrap()
}

fn native_code(error: &PortError) -> Option<&str> {
    match error {
        PortError::Database(error) => DatabaseError::native_code(error),
        other => panic!("the server refuses, not {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn each_policy_s_lease_lands_on_its_own_server_under_the_writer_s_login() {
    let pair = pair().await;
    let runtime = open_pair(&pair).await;
    let role = PostgresRole::new(TENANT_ROLE).unwrap();
    let principal = runtime.principal_source(role.into()).unwrap();
    for (source, role) in [
        (runtime.login_source(), DEFAULT_ROLE),
        (principal, TENANT_ROLE),
    ] {
        for policy in POLICIES {
            let leased = source.acquire(policy, None).await.unwrap();
            assert_eq!(
                server(leased.connection.as_ref()).await,
                [
                    Value::Boolean(policy != ReadPolicy::WriterOnly),
                    Value::from(APPLICATION_LOGIN),
                    Value::from(role),
                ],
                "{policy:?} as {role}"
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_standby_itself_refuses_a_write_and_each_level_the_reader_does_not_declare() {
    let pair = pair().await;
    let runtime = open_pair(&pair).await;
    let lease = lease_on(runtime.as_ref(), Route::Reader).await.unwrap();
    let written = lease
        .execute_count(&statement("insert into entry values (2)", []))
        .await;
    assert_eq!(native_code(&written.unwrap_err()), Some("25006"));

    let declared = runtime.declared_routes().reader.unwrap();
    for isolation in [
        IsolationLevel::ReadCommitted,
        IsolationLevel::RepeatableRead,
        IsolationLevel::Serializable,
    ] {
        let mode = TransactionMode {
            access: AccessMode::ReadOnly,
            isolation,
        };
        let begun = runtime
            .login_source()
            .acquire(only(Route::Reader), Some(mode.into()))
            .await;
        if declared.read_only_isolation.contains(&isolation) {
            finished(begun.unwrap().connection, TransactionEnd::Commit).await;
        } else {
            let refused = begun.err().unwrap();
            assert_eq!(native_code(&refused.failure.error), Some("0A000"));
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_commit_shows_on_the_reader_only_once_the_standby_replays_it() {
    let pair = pair().await;
    let runtime = open_pair(&pair).await;
    let role = PostgresRole::new(TENANT_ROLE).unwrap();
    let sources = [
        runtime.login_source(),
        runtime.principal_source(role.into()).unwrap(),
    ];
    let (before, after) = (vec![Value::Int64(1)], [1, 2].map(Value::Int64).to_vec());

    let paused = pair.pause_replay().await;
    let writer = lease_on(runtime.as_ref(), Route::Writer).await.unwrap();
    let insert = statement("insert into entry values (2)", []);
    assert_eq!(writer.execute_count(&insert).await.unwrap(), 1);
    for source in &sources {
        for (policy, seen) in POLICIES.into_iter().zip([&after, &before, &before]) {
            assert_eq!(&entries(source.as_ref(), policy).await, seen, "{policy:?}");
        }
    }
    paused.resume().await;
    for source in &sources {
        for policy in POLICIES {
            assert_eq!(entries(source.as_ref(), policy).await, after, "{policy:?}");
        }
    }
}

/// Commits rows 2 to 4 on the primary, each once the standby has applied it.
async fn commit_through_the_standby(pair: &ReplicationPair) {
    for id in 2..=4 {
        let insert = format!("insert into entry values ({id})");
        timeout(Duration::from_secs(10), pair.primary().query(&insert))
            .await
            .expect("the standby applies the commit");
    }
}

// On one thread, a request the pause left unsent would go out only once the
// resume that ends it had finished.
#[tokio::test]
async fn a_pause_dropped_before_it_takes_hold_leaves_the_standby_replaying() {
    let pair = pair().await;
    tokio::select! {
        biased;
        _ = pair.pause_replay() => panic!("the standby is asked whether it has paused"),
        () = ready(()) => {}
    }
    commit_through_the_standby(&pair).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pair_given_up_with_its_replay_paused_is_clean_for_the_next_test() {
    let given_up = pair().await;
    let database = given_up.primary().application_name(Route::Writer);
    mem::forget(given_up.pause_replay().await);
    drop(given_up);

    let pair = pair().await;
    let left = format!("select count(*) from pg_database where datname = '{database}'");
    assert_eq!(pair.primary().query(&left).await, [[Some("0".to_owned())]]);
    commit_through_the_standby(&pair).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_endpoint_with_root_certificates_does_not_go_on_in_plaintext_where_tls_is_declined() {
    let pair = pair().await;
    let authorities = provisioner()
        .certificate_authorities(&PINNED_POSTGRES)
        .await;
    let trusted = RootCertificates::from_pem(authorities.server.as_bytes()).unwrap();
    let plaintext = pair.primary().endpoint().min_size(0);
    open(plaintext.clone()).await.unwrap();

    let refused = open(plaintext.root_certificates(trusted)).await.err();
    let refused = refused.unwrap();
    let PortError::Startup(startup) = &refused else {
        panic!("the runtime is not ready, not {refused:?}");
    };
    assert_eq!(
        acquisition_reason(startup.cause()),
        Some(ConnectionAcquisitionReason::PreparationFailed)
    );
    let told = told(&refused);
    assert!(told.contains("server does not support TLS"), "{told}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reader_that_declines_tls_at_one_address_is_no_outage_where_the_next_is() {
    let pair = pair().await;
    let primary = pair.primary();
    let authorities = provisioner()
        .certificate_authorities(&PINNED_POSTGRES)
        .await;
    let trusted = RootCertificates::from_pem(authorities.server.as_bytes()).unwrap();
    let (declining, absent) = (primary.relay().await, primary.relay().await);
    let servers = [&declining, &absent].map(|relay| (SERVER_NAME, Some(relay)));
    let deferring = || {
        let reader = primary
            .named_endpoint(Route::Reader, &servers, primary.password())
            .min_size(0)
            .root_certificates(trusted.clone());
        open_deferring(primary.endpoint(), reader, Duration::from_secs(2))
    };

    declining.refuse();
    absent.refuse();
    let runtime = deferring().await.unwrap();
    declining.resume();
    let preferred = runtime
        .login_source()
        .acquire(ReadPolicy::ReaderPreferred, None)
        .await;
    assert_eq!(
        ended_on_the_reader(preferred),
        Some(ConnectionAcquisitionReason::PreparationFailed)
    );

    let refused = async || {
        let refused = deferring().await.err().unwrap();
        let PortError::Startup(startup) = &refused else {
            panic!("the runtime is not ready, not {refused:?}");
        };
        assert_eq!(
            (startup.route(), acquisition_reason(startup.cause())),
            (
                Route::Reader,
                Some(ConnectionAcquisitionReason::PreparationFailed)
            )
        );
        let told = told(&refused);
        assert!(told.contains("server does not support TLS"), "{told}");
    };
    refused().await;
    absent.resume();
    absent.stall_at(TLS_REQUESTED);
    refused().await;
    absent.stalled().await;
}
