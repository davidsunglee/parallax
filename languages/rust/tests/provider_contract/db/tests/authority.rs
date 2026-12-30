mod common;

use std::future::poll_fn;
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

use common::{
    RETURNED, WriterLeases, acquisition_reason, column, database, eventually, finished,
    invalidated, open, open_within, released, statement, told,
};
use parallax_core::{
    AccessMode, CleanupCode, ConnectionAcquisitionReason, ConnectionReleaseDisposition,
    ConnectionSource, DatabaseAuthorization, DatabasePort, EndedTransaction, IsolationLevel,
    NeutralType, PortConnection, PortError, TransactionEnd, TransactionMode, Value,
};
use parallax_fixture_db::{
    APPLICATION_LOGIN, DEFAULT_ROLE, QUOTED_ROLE, REFUSED_ROLE, TENANT_ROLE, TestDatabase,
};
use parallax_postgres::PostgresRole;
use tokio::time::timeout;

const WRITABLE: TransactionMode = TransactionMode {
    access: AccessMode::ReadWrite,
    isolation: IsolationLevel::ReadCommitted,
};

/// A budget the relay's stalls outlast.
const SHORT_BUDGET: Duration = Duration::from_secs(1);

fn acting_as(runtime: &dyn DatabasePort, role: &str) -> Arc<dyn ConnectionSource> {
    runtime
        .principal_source(PostgresRole::new(role).unwrap().into())
        .unwrap()
}

/// The session `lease` runs on, and the login and the role it runs as.
async fn identity(lease: &dyn PortConnection) -> (Value, String, String) {
    let rows = lease
        .execute_rows(&statement(
            "select pg_backend_pid(), cast(session_user as text), cast(current_user as text)",
            [],
        ))
        .await
        .unwrap();
    let name = |cell| match rows.row(0).value(cell, NeutralType::String) {
        Ok(Value::String(name)) => name,
        other => panic!("a role's name is text, not {other:?}"),
    };
    let session = rows.row(0).value(0, NeutralType::Int32).unwrap();
    (session, name(1), name(2))
}

fn as_login(session: &Value) -> (Value, String, String) {
    (
        session.clone(),
        APPLICATION_LOGIN.to_owned(),
        DEFAULT_ROLE.to_owned(),
    )
}

/// The session the next login lease of `runtime` runs on, which is under the
/// role the server configured for the login, and free of any other lease.
async fn next_login_session(runtime: &dyn DatabasePort) -> Value {
    let lease = runtime.login_source().lease(None).await.unwrap();
    let identity = identity(lease.as_ref()).await;
    assert_eq!(identity, as_login(&identity.0));
    assert_eq!(released(lease.release()).await, RETURNED);
    identity.0
}

fn reason<T>(refused: &Result<T, PortError>) -> Option<ConnectionAcquisitionReason> {
    refused.as_ref().err().and_then(acquisition_reason)
}

/// A database whose `table` only `role` may read and write.
async fn table_of(database: &TestDatabase, table: &str, role: &str) {
    let role = parallax_postgres::DIALECT.quote(role);
    database
        .query(&format!(
            "create table {table} (id bigint); grant select, insert on {table} to {role}"
        ))
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reused_session_runs_each_lease_as_its_own_role_alone() {
    let database = database().await;
    table_of(&database, "tenant_note", TENANT_ROLE).await;
    table_of(&database, "quoted_note", QUOTED_ROLE).await;
    let runtime = open(database.application_endpoint().max_size(1))
        .await
        .unwrap();
    assert_eq!(&*runtime.login_identity(), APPLICATION_LOGIN);
    let session = next_login_session(runtime.as_ref()).await;
    for (role, own, other) in [
        (TENANT_ROLE, "tenant_note", "quoted_note"),
        (QUOTED_ROLE, "quoted_note", "tenant_note"),
    ] {
        let source = acting_as(runtime.as_ref(), role);
        let lease = source.lease(None).await.unwrap();
        assert_eq!(
            identity(lease.as_ref()).await,
            (
                session.clone(),
                APPLICATION_LOGIN.to_owned(),
                role.to_owned()
            )
        );
        let insert = |table| statement(&format!("insert into {table} values (1)"), []);
        assert_eq!(lease.execute_count(&insert(own)).await.unwrap(), 1);
        let denied = lease.execute_count(&insert(other)).await.unwrap_err();
        assert!(denied.to_string().contains("permission denied"), "{denied}");
        assert_eq!(released(lease.release()).await, RETURNED);
    }
    assert_eq!(next_login_session(runtime.as_ref()).await, session);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_login_itself_may_use_no_table_of_a_role_it_may_take() {
    let database = database().await;
    for role in [TENANT_ROLE, QUOTED_ROLE] {
        table_of(&database, "note", role).await;
        for (holder, held) in [(role, "t"), (APPLICATION_LOGIN, "f"), (DEFAULT_ROLE, "f")] {
            let asked = format!("select has_table_privilege('{holder}', 'note', 'select, insert')");
            let answered = database.query(&asked).await;
            assert_eq!(answered, [[Some(held.to_owned())]], "{holder} of {role}'s");
        }
        database.query("drop table note").await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_role_named_by_a_word_the_server_reserves_is_taken() {
    let role = "current_user";
    let database = database().await;
    // Another run on the shared server may be creating the same role.
    database
        .query(&format!(
            "do $$ begin create role \"{role}\"; grant \"{role}\" to {APPLICATION_LOGIN}; \
             exception when duplicate_object or unique_violation then null; end $$"
        ))
        .await;
    let runtime = open(database.application_endpoint()).await.unwrap();
    let lease = acting_as(runtime.as_ref(), role).lease(None).await.unwrap();
    assert_eq!(identity(lease.as_ref()).await.2, role);
    assert_eq!(released(lease.release()).await, RETURNED);
}

#[tokio::test(flavor = "multi_thread")]
async fn every_exit_of_a_reusable_session_gives_its_role_back() {
    let database = database().await;
    let runtime = open(database.application_endpoint().max_size(1))
        .await
        .unwrap();
    let source = acting_as(runtime.as_ref(), TENANT_ROLE);
    let session = next_login_session(runtime.as_ref()).await;

    for end in [TransactionEnd::Commit, TransactionEnd::Rollback] {
        let lease = source.lease(Some(WRITABLE)).await.unwrap();
        assert_eq!(identity(lease.as_ref()).await.2, TENANT_ROLE);
        assert_eq!(finished(lease, end).await, RETURNED, "{end:?}");
        assert_eq!(next_login_session(runtime.as_ref()).await, session);
    }

    let lease = source.lease(None).await.unwrap();
    let failed = lease.execute_rows(&statement("select 1 / 0", [])).await;
    assert!(failed.is_err());
    assert_eq!(released(lease.release()).await, RETURNED);
    assert_eq!(next_login_session(runtime.as_ref()).await, session);

    drop(source.lease(None).await.unwrap());
    assert_eq!(next_login_session(runtime.as_ref()).await, session);

    let lease = source.lease(None).await.unwrap();
    drop(lease.release());
    assert_eq!(next_login_session(runtime.as_ref()).await, session);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_that_cannot_be_reused_is_disposed_of_for_its_own_reason() {
    let database = database().await;
    let runtime = open(database.application_endpoint().max_size(1))
        .await
        .unwrap();
    let source = acting_as(runtime.as_ref(), TENANT_ROLE);

    let suspect = source.lease(None).await.unwrap();
    let session = identity(suspect.as_ref()).await.0;
    let abandoned = timeout(
        Duration::from_millis(100),
        suspect.execute_rows(&statement("select pg_sleep(30)", [])),
    )
    .await;
    assert!(abandoned.is_err());
    assert_eq!(
        released(suspect.release()).await,
        invalidated(CleanupCode::Suspect)
    );
    assert_ne!(next_login_session(runtime.as_ref()).await, session);

    let ended = source.lease(Some(WRITABLE)).await.unwrap();
    database.terminate_sessions().await;
    let failed = ended.execute_rows(&statement("select 1", [])).await;
    assert!(failed.is_err());
    assert_eq!(
        finished(ended, TransactionEnd::Rollback).await,
        invalidated(CleanupCode::StateUnreadable)
    );
    next_login_session(runtime.as_ref()).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_role_the_server_refuses_fails_the_acquisition_untold_and_disposes_of_the_session() {
    let database = database().await;
    let runtime = open(database.application_endpoint().max_size(1))
        .await
        .unwrap();
    for role in [REFUSED_ROLE, "parallax_missing"] {
        let session = next_login_session(runtime.as_ref()).await;
        for transaction in [None, Some(WRITABLE)] {
            let refused = acting_as(runtime.as_ref(), role)
                .lease(transaction)
                .await
                .err()
                .unwrap();
            assert_eq!(
                acquisition_reason(&refused),
                Some(ConnectionAcquisitionReason::AuthorizationFailed)
            );
            let told = told(&refused);
            assert!(!told.contains(role), "{told}");
        }
        assert_ne!(next_login_session(runtime.as_ref()).await, session);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_authorization_of_another_adapter_is_refused_as_it_is_bound() {
    let database = database().await;
    let runtime = open(database.endpoint()).await.unwrap();
    let refused = runtime
        .principal_source(DatabaseAuthorization::new("tenant-secret"))
        .err()
        .unwrap();
    assert!(
        matches!(refused, PortError::Authorization(_)),
        "{refused:?}"
    );
    let told = told(&refused);
    assert!(!told.contains("tenant-secret"), "{told}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reservation_runs_as_the_login_whatever_role_work_runs_as() {
    let database = database().await;
    let runtime = open(database.application_endpoint()).await.unwrap();
    let working = acting_as(runtime.as_ref(), TENANT_ROLE)
        .lease(Some(WRITABLE))
        .await
        .unwrap();
    let reservation = runtime.acquire_for_reservation().await.unwrap();
    let reserving = identity(reservation.as_ref()).await;
    assert_eq!(reserving, as_login(&reserving.0));
    assert_eq!(released(reservation.release()).await, RETURNED);
    assert_eq!(identity(working.as_ref()).await.2, TENANT_ROLE);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_commit_answers_before_a_stalled_reset_which_then_disposes_of_the_session() {
    let database = database().await;
    table_of(&database, "tenant_note", TENANT_ROLE).await;
    let relay = database.relay().await;
    let endpoint = database.application_endpoint_through(&relay);
    let runtime = open_within(endpoint.max_size(1), SHORT_BUDGET)
        .await
        .unwrap();
    let source = acting_as(runtime.as_ref(), TENANT_ROLE);
    let lease = source.lease(Some(WRITABLE)).await.unwrap();
    let session = identity(lease.as_ref()).await.0;
    lease
        .execute_count(&statement("insert into tenant_note values (1)", []))
        .await
        .unwrap();

    relay.stall_at("reset role");
    let EndedTransaction {
        result,
        mut release,
    } = lease.finish(TransactionEnd::Commit).await;
    result.unwrap();
    relay.stalled().await;
    assert_eq!(
        database.query("select count(*) from tenant_note").await,
        [[Some("1".to_owned())]]
    );
    let holding = Duration::from_millis(100);
    assert!(timeout(holding, &mut release).await.is_err());
    assert!(timeout(holding, source.lease(None)).await.is_err());
    assert_eq!(
        released(release).await,
        invalidated(CleanupCode::AuthorizationRestoreFailed)
    );

    relay.resume();
    assert_ne!(next_login_session(runtime.as_ref()).await, session);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reset_nobody_awaits_is_bounded_and_disposes_of_the_session_all_the_same() {
    let database = database().await;
    let relay = database.relay().await;
    let endpoint = database
        .application_endpoint_through(&relay)
        .max_size(1)
        .min_size(0);
    let runtime = open_within(endpoint, SHORT_BUDGET).await.unwrap();
    let lease = acting_as(runtime.as_ref(), TENANT_ROLE)
        .lease(None)
        .await
        .unwrap();
    let session = identity(lease.as_ref()).await.0;
    relay.stall_at("reset role");
    drop(lease);
    relay.stalled().await;
    tokio::time::sleep(SHORT_BUDGET).await;
    relay.resume();
    assert_ne!(next_login_session(runtime.as_ref()).await, session);
    eventually("the session whose reset stalled closing", || async {
        database.sessions().await == 1
    })
    .await;
}

// The relay has a runtime of its own, so the reset's answer arrives while the
// pool's one thread is blocked and is first read past the deadline.
#[test]
fn a_reset_answered_after_the_budget_is_spent_disposes_of_the_session() {
    let relaying = tokio::runtime::Runtime::new().unwrap();
    let (database, relay) = relaying.block_on(async {
        let database = database().await;
        let relay = database.relay().await;
        (database, relay)
    });
    let pooling = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    pooling.block_on(async {
        let endpoint = database.application_endpoint_through(&relay);
        let runtime = open_within(endpoint.max_size(1), SHORT_BUDGET)
            .await
            .unwrap();
        let session = next_login_session(runtime.as_ref()).await;
        let lease = acting_as(runtime.as_ref(), TENANT_ROLE)
            .lease(None)
            .await
            .unwrap();
        relay.stall_at("reset role");
        let release = lease.release();
        relay.stalled().await;
        relay.resume();
        std::thread::sleep(SHORT_BUDGET);
        assert_eq!(
            released(release).await,
            invalidated(CleanupCode::AuthorizationRestoreFailed)
        );
        assert_ne!(next_login_session(runtime.as_ref()).await, session);
    });
}

/// Why an acquisition as a principal fails when the server never answers
/// `text`, one of its setup commands, once the pool's one connection has
/// proved to be another session, under the login's role, and free exactly once.
async fn unanswered_setup(
    text: &'static str,
    transaction: Option<TransactionMode>,
) -> Option<ConnectionAcquisitionReason> {
    let database = database().await;
    let relay = database.relay().await;
    let endpoint = database.application_endpoint_through(&relay);
    let runtime = open_within(endpoint.max_size(1), SHORT_BUDGET)
        .await
        .unwrap();
    let source = acting_as(runtime.as_ref(), TENANT_ROLE);
    let session = next_login_session(runtime.as_ref()).await;
    relay.stall_at(text);
    let refused = source.lease(transaction).await;
    relay.stalled().await;
    relay.resume();
    assert_ne!(next_login_session(runtime.as_ref()).await, session);
    let _held = source.lease(None).await.unwrap();
    assert_eq!(
        reason(&source.lease(None).await),
        Some(ConnectionAcquisitionReason::Timeout),
        "one connection serves one lease"
    );
    reason(&refused)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_role_unanswered_within_the_budget_is_a_timeout() {
    assert_eq!(
        unanswered_setup("set role", None).await,
        Some(ConnectionAcquisitionReason::Timeout)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_transaction_unopened_after_its_role_was_taken_is_a_timeout() {
    assert_eq!(
        unanswered_setup("start transaction", Some(WRITABLE)).await,
        Some(ConnectionAcquisitionReason::Timeout)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_acquisition_dropped_while_its_role_is_taken_leaves_no_role_behind() {
    let database = database().await;
    let relay = database.relay().await;
    let endpoint = database.application_endpoint_through(&relay);
    let runtime = open(endpoint.max_size(1)).await.unwrap();
    let source = acting_as(runtime.as_ref(), TENANT_ROLE);
    let session = next_login_session(runtime.as_ref()).await;
    for text in ["set role", "start transaction"] {
        relay.stall_at(text);
        tokio::select! {
            _ = source.lease(Some(WRITABLE)) => panic!("the setup stalls at `{text}`"),
            () = relay.stalled() => {}
        }
        relay.resume();
        assert_ne!(next_login_session(runtime.as_ref()).await, session);
    }
}

// One thread, so that the role's answer is read only where the test awaits.
#[tokio::test]
async fn a_role_taken_after_the_budget_is_spent_admits_nothing() {
    let database = database().await;
    let runtime = open_within(database.application_endpoint().max_size(1), SHORT_BUDGET)
        .await
        .unwrap();
    let source = acting_as(runtime.as_ref(), TENANT_ROLE);
    let session = next_login_session(runtime.as_ref()).await;
    let mut acquiring = source.lease(None);
    let first = poll_fn(|context| Poll::Ready(acquiring.as_mut().poll(context).is_ready())).await;
    assert!(!first, "the role awaits the server");
    tokio::time::sleep(SHORT_BUDGET).await;
    assert_eq!(
        reason(&acquiring.await),
        Some(ConnectionAcquisitionReason::Timeout)
    );
    assert_ne!(next_login_session(runtime.as_ref()).await, session);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_transaction_opened_under_a_role_on_a_runtime_closed_meanwhile_is_refused() {
    let database = database().await;
    let relay = database.relay().await;
    let runtime = open(database.application_endpoint_through(&relay).max_size(1))
        .await
        .unwrap();
    let source = acting_as(runtime.as_ref(), TENANT_ROLE);
    relay.stall_at("set role");
    let closing = async {
        relay.stalled().await;
        runtime.close();
        relay.resume();
    };
    let (refused, ()) = tokio::join!(source.lease(Some(WRITABLE)), closing);
    assert_eq!(reason(&refused), Some(ConnectionAcquisitionReason::Closed));
    eventually("every session closing", || async {
        database.sessions().await == 0
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_lost_while_its_role_is_taken_is_unavailable() {
    let database = database().await;
    let relay = database.relay().await;
    let runtime = open(database.application_endpoint_through(&relay).max_size(1))
        .await
        .unwrap();
    let source = acting_as(runtime.as_ref(), TENANT_ROLE);
    relay.stall_at("set role");
    let losing = async {
        relay.stalled().await;
        database.terminate_sessions().await;
        eventually("the session ending", || async {
            database.sessions().await == 0
        })
        .await;
        relay.resume();
    };
    let (refused, ()) = tokio::join!(source.lease(None), losing);
    assert_eq!(
        reason(&refused),
        Some(ConnectionAcquisitionReason::Unavailable)
    );
    next_login_session(runtime.as_ref()).await;
}

#[test]
fn a_reset_its_stopped_runtime_never_ran_leaves_the_release_unconfirmed() {
    let pool_runtime = tokio::runtime::Runtime::new().unwrap();
    let (database, leases) = pool_runtime.block_on(async {
        let database = database().await;
        let runtime = open(database.application_endpoint()).await.unwrap();
        let source = acting_as(runtime.as_ref(), TENANT_ROLE);
        let leases = [
            source.lease(None).await.unwrap(),
            source.lease(None).await.unwrap(),
        ];
        (database, leases)
    });
    pool_runtime.shutdown_background();
    let caller = tokio::runtime::Runtime::new().unwrap();
    let [handed_back, dropped] = leases;
    let release = handed_back.release();
    assert_eq!(
        caller.block_on(released(release)),
        (
            ConnectionReleaseDisposition::Unconfirmed,
            Some(CleanupCode::HandoffFailed)
        )
    );
    drop(dropped);
    drop(database);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_statement_prepared_under_one_role_is_judged_under_the_next() {
    let database = database().await;
    table_of(&database, "tenant_note", TENANT_ROLE).await;
    let runtime = open(database.application_endpoint().max_size(1))
        .await
        .unwrap();
    let read = "select id from tenant_note";
    let permitted = acting_as(runtime.as_ref(), TENANT_ROLE)
        .lease(None)
        .await
        .unwrap();
    let rows = column(permitted.as_ref(), read, [], NeutralType::Int64).await;
    assert_eq!(rows.unwrap(), []);
    assert_eq!(released(permitted.release()).await, RETURNED);
    let denied = acting_as(runtime.as_ref(), QUOTED_ROLE)
        .lease(None)
        .await
        .unwrap();
    let refused = column(denied.as_ref(), read, [], NeutralType::Int64).await;
    assert!(refused.is_err());
}
