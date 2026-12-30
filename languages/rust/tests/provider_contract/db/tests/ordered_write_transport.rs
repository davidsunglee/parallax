//! Ordered write transport against a real server: which connections hold it,
//! and what an invocation establishes of each statement it presented.

mod common;

use std::num::NonZeroUsize;

use common::{
    Established, RETURNED, WriterLeases, database, eventually, finished, invalidated, open,
    refused_end, released, statement,
};
use parallax_core::{
    AccessMode, CleanupCode, DatabaseAdapter, DatabasePort, IsolationLevel, OrderedWriteResult,
    PortConnection, PortError, ResourceReportSink, Statement, StatementOutcome, TransactionEnd,
    TransactionMode, Value,
};
use parallax_fixture_db::TestDatabase;
use parallax_postgres::{PostgresAdapter, PostgresEndpoint};

const READ_WRITE: TransactionMode = TransactionMode {
    access: AccessMode::ReadWrite,
    isolation: IsolationLevel::ReadCommitted,
};

const CLOSED: Established = invalidated(CleanupCode::StateUnreadable);
const SUSPECT: Established = invalidated(CleanupCode::Suspect);

/// A database that stores [`UNCHANGED`], where no two policies may be noted
/// alike, and logs the text of each statement writing either table.
async fn insured() -> TestDatabase {
    let database = database().await;
    database
        .query(
            "create table policy (id integer primary key, note text unique); \
             create table claim (id integer primary key, note text); \
             insert into policy values (1, 'one'), (2, 'two'); \
             insert into claim values (10, 'open'), (11, 'open'), (12, 'open'); \
             create table write_log (position serial, statement text); \
             create function log_write() returns trigger language plpgsql as \
             $$ begin insert into write_log (statement) values (current_query()); \
             return null; end $$; \
             create trigger log_write after update or delete on policy \
             for each statement execute function log_write(); \
             create trigger log_write after update or delete on claim \
             for each statement execute function log_write()",
        )
        .await;
    database
}

/// Every policy and claim, each as its key and note.
async fn stored(database: &TestDatabase) -> Vec<String> {
    let rows = database
        .query(
            "select id || ' ' || note from policy union all \
             select id || ' ' || note from claim order by 1",
        )
        .await;
    rows.into_iter().flatten().flatten().collect()
}

/// Policies 1 and 2 and claims 10, 11 and 12, as [`stored`] answers them.
const UNCHANGED: [&str; 5] = ["1 one", "10 open", "11 open", "12 open", "2 two"];

fn text(text: &str) -> Value {
    Value::String(text.to_owned())
}

fn note_policy(id: i32, note: &str) -> Statement {
    let sql = "update policy set note = ? where id = ?";
    statement(sql, [text(note), Value::Int32(id)])
}

fn note_claim(id: i32, note: &str) -> Statement {
    let sql = "update claim set note = ? where id = ?";
    statement(sql, [text(note), Value::Int32(id)])
}

fn delete_claim(id: i32) -> Statement {
    statement("delete from claim where id = ?", [Value::Int32(id)])
}

/// A deletion whose key the server's type of it refuses.
fn unbindable() -> Statement {
    statement("delete from claim where id = ?", [Value::Int64(10)])
}

async fn transaction(runtime: &dyn DatabasePort) -> Box<dyn PortConnection> {
    runtime
        .login_source()
        .lease(Some(READ_WRITE))
        .await
        .unwrap()
}

async fn written(lease: &dyn PortConnection, statements: &[Statement]) -> OrderedWriteResult {
    let transport = lease.ordered_write_transport().unwrap();
    transport.execute_ordered_writes(statements).await
}

fn told(error: &PortError) -> String {
    match error {
        PortError::Database(error) => error
            .native_code()
            .map_or_else(|| error.to_string(), str::to_owned),
        other => panic!("a database error, not {other:?}"),
    }
}

/// Each outcome `result` confirms: a count, a failure's SQLSTATE or message,
/// or a dash where the statement did not run.
fn confirmed(result: &OrderedWriteResult) -> Vec<String> {
    result
        .confirmed_outcomes()
        .iter()
        .map(|outcome| match outcome {
            StatementOutcome::Affected(rows) => rows.to_string(),
            StatementOutcome::Failed(error) => told(error),
            StatementOutcome::NotExecuted => "-".to_owned(),
        })
        .collect()
}

/// The outcomes of an invocation that was not interrupted.
fn complete(result: &OrderedWriteResult) -> Vec<String> {
    assert!(
        matches!(result, OrderedWriteResult::Complete(_)),
        "{result:?}"
    );
    confirmed(result)
}

/// The confirmed outcomes of an interrupted invocation, its unconfirmed and
/// unsent counts, and its failure's SQLSTATE where the server reported it.
fn interrupted(result: &OrderedWriteResult) -> (Vec<String>, usize, usize, Option<String>) {
    let OrderedWriteResult::Interrupted {
        unconfirmed_count,
        unsent_count,
        error: PortError::Database(error),
        ..
    } = result
    else {
        panic!("an interruption, not {result:?}");
    };
    (
        confirmed(result),
        *unconfirmed_count,
        *unsent_count,
        error.native_code().map(str::to_owned),
    )
}

/// `lease`'s commit is refused, which leaves nothing it wrote.
async fn cannot_commit(database: &TestDatabase, lease: Box<dyn PortConnection>) {
    let (refused, _) = refused_end(lease, TransactionEnd::Commit).await;
    assert!(
        refused.to_string().contains("so it was not committed"),
        "{refused}"
    );
    eventually("the disposed session ending", || async {
        database.sessions().await == 0
    })
    .await;
    assert_eq!(stored(database).await, UNCHANGED);
}

/// Waits until a session waits for a lock another holds.
async fn waiting(database: &TestDatabase) {
    eventually("a write waiting for a lock", || async {
        let waiting = "select 1 from pg_stat_activity \
             where datname = current_database() and wait_event_type = 'Lock'";
        !database.query(waiting).await.is_empty()
    })
    .await;
}

/// Holds claim 10 under the control session's row lock until it rolls back.
async fn lock_claim(database: &TestDatabase) {
    database
        .query("begin; select 1 from claim where id = 10 for update")
        .await;
}

/// A runtime of at most one connection and none kept open, so that a disposed
/// session is seen to end.
async fn lone(endpoint: PostgresEndpoint) -> Box<dyn DatabasePort> {
    open(endpoint.max_size(1).min_size(0)).await.unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn exactly_the_connections_acquired_in_a_transaction_hold_the_operation() {
    let database = database().await;
    let runtime = open(database.endpoint()).await.unwrap();
    let alone = runtime.login_source().lease(None).await.unwrap();
    let reserving = runtime.acquire_for_reservation().await.unwrap();
    let writing = transaction(runtime.as_ref()).await;
    let read_only = TransactionMode {
        access: AccessMode::ReadOnly,
        ..READ_WRITE
    };
    let reading = runtime.login_source().lease(Some(read_only)).await.unwrap();
    assert_eq!(
        [&alone, &reserving, &writing, &reading]
            .map(|lease| lease.ordered_write_transport().is_some()),
        [false, false, true, true]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn mixed_writes_run_in_order_with_their_own_counts_whatever_is_already_prepared() {
    let quoted = |id, note| {
        let sql = "update policy set note = '? %s ' || cast(? as text) where id = ?";
        statement(sql, [text(note), Value::Int32(id)])
    };
    let deleted_from = |id| statement("delete from claim where id > ?", [Value::Int32(id)]);
    let writes = [
        quoted(1, "first"),
        deleted_from(10),
        note_claim(10, "noted"),
        statement("delete from policy where id = ?", [Value::Int32(3)]),
        quoted(2, "again"),
    ];
    let warming = [
        quoted(0, ""),
        deleted_from(100),
        note_claim(0, ""),
        statement("delete from policy where id = ?", [Value::Int32(0)]),
    ];
    for (capacity, warmed) in [
        (16, &warming[..0]),
        (16, &warming[1..3]),
        (16, &warming[..]),
        (1, &warming[1..2]),
    ] {
        let database = insured().await;
        let runtime = PostgresAdapter::builder(database.endpoint())
            .build()
            .open(
                NonZeroUsize::new(capacity).unwrap(),
                ResourceReportSink::inert(),
            )
            .await
            .unwrap();
        let lease = transaction(runtime.as_ref()).await;
        for write in warmed {
            assert_eq!(lease.execute_count(write).await.unwrap(), 0);
        }
        let result = written(lease.as_ref(), &writes).await;
        assert_eq!(complete(&result), ["1", "2", "1", "0", "1"]);
        assert_eq!(finished(lease, TransactionEnd::Commit).await, RETURNED);
        let logged = database
            .query("select statement from write_log order by position")
            .await;
        let logged: Vec<String> = logged.into_iter().flatten().flatten().collect();
        let quoted = "update policy set note = '? %s ' || cast($1 as text) where id = $2";
        assert_eq!(
            logged[warmed.len()..],
            [
                quoted,
                "delete from claim where id > $1",
                "update claim set note = $1 where id = $2",
                "delete from policy where id = $1",
                quoted,
            ],
            "{} of the statements were prepared, of at most {capacity}",
            warmed.len()
        );
        assert_eq!(
            stored(&database).await,
            ["1 ? %s first", "10 noted", "2 ? %s again"]
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_prepared_invocation_sends_its_last_write_before_its_first_answers() {
    let database = insured().await;
    let relay = database.relay().await;
    let runtime = open(database.application_endpoint_through(&relay))
        .await
        .unwrap();
    for table in ["policy", "claim", "write_log", "write_log_position_seq"] {
        database
            .query(&format!("grant all on {table} to public"))
            .await;
    }
    let lease = transaction(runtime.as_ref()).await;
    let writes = |note| {
        [
            note_claim(10, "waited"),
            delete_claim(11),
            note_policy(1, note),
        ]
    };
    for write in writes("") {
        lease.execute_count(&write).await.unwrap();
    }
    assert_eq!(finished(lease, TransactionEnd::Rollback).await, RETURNED);
    lock_claim(&database).await;
    let lease = transaction(runtime.as_ref()).await;
    relay.stall_at("the last bind");
    let releasing = async {
        relay.stalled().await;
        relay.resume();
        waiting(&database).await;
        database.query("rollback").await;
    };
    let writes = writes("the last bind");
    let (result, ()) = tokio::join!(written(lease.as_ref(), &writes), releasing);
    assert_eq!(complete(&result), ["1", "1", "1"]);
    assert_eq!(finished(lease, TransactionEnd::Commit).await, RETURNED);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_failure_is_its_own_statement_s_and_confirms_what_it_kept_from_running() {
    let database = insured().await;
    let runtime = lone(database.endpoint()).await;
    let lease = transaction(runtime.as_ref()).await;
    let colliding = [
        note_claim(10, "noted"),
        note_policy(1, "two"),
        delete_claim(11),
        note_claim(12, "noted"),
    ];
    let failed = written(lease.as_ref(), &colliding).await;
    assert_eq!(complete(&failed), ["1", "23505", "-", "-"]);
    let StatementOutcome::Failed(PortError::Database(violation)) = &failed.confirmed_outcomes()[1]
    else {
        panic!("a database failure: {failed:?}");
    };
    assert_eq!(violation.violated_index(), Some("policy_note_key"));
    let again = written(lease.as_ref(), &colliding[..3]).await;
    assert_eq!(
        complete(&again),
        ["25P02", "-", "-"],
        "the transaction had failed before the invocation began"
    );
    let one = written(lease.as_ref(), &colliding[..1]).await;
    assert_eq!(complete(&one), ["25P02"]);
    assert_eq!(finished(lease, TransactionEnd::Rollback).await, RETURNED);
    assert_eq!(stored(&database).await, UNCHANGED);
}

#[tokio::test(flavor = "multi_thread")]
async fn one_statement_is_an_invocation_of_its_own() {
    let database = insured().await;
    let runtime = lone(database.endpoint()).await;
    let lease = transaction(runtime.as_ref()).await;
    let result = written(lease.as_ref(), &[delete_claim(11)]).await;
    assert_eq!(complete(&result), ["1"]);
    assert_eq!(finished(lease, TransactionEnd::Commit).await, RETURNED);
    assert_eq!(
        stored(&database).await,
        ["1 one", "10 open", "12 open", "2 two"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_bind_is_its_own_statement_s_failure_and_nothing_after_it_runs() {
    let database = insured().await;
    let runtime = lone(database.endpoint()).await;
    let refused = "database statement failed: error serializing parameter 0";
    for (writes, outcomes) in [
        (
            &[note_claim(10, "noted"), unbindable(), delete_claim(11)][..],
            &["1", refused, "-"][..],
        ),
        (&[note_claim(10, "noted"), unbindable()], &["1", refused]),
    ] {
        let lease = transaction(runtime.as_ref()).await;
        let result = written(lease.as_ref(), writes).await;
        assert_eq!(complete(&result), outcomes);
        let kept = lease
            .execute_count(&delete_claim(11))
            .await
            .expect("the transaction never failed on the server");
        assert_eq!(kept, 1);
        assert_eq!(finished(lease, TransactionEnd::Rollback).await, RETURNED);
    }
    assert_eq!(stored(&database).await, UNCHANGED);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_interrupted_invocation_s_connection_is_not_reused_though_its_session_is_open() {
    let database = insured().await;
    let runtime = lone(database.endpoint()).await;
    let unproven = statement("delete from claim where id = ?", []);
    let writes = [note_claim(10, "noted"), unproven, delete_claim(11)];
    for committing in [false, true] {
        let lease = transaction(runtime.as_ref()).await;
        let result = written(lease.as_ref(), &writes).await;
        assert_eq!(interrupted(&result), (vec!["1".to_owned()], 2, 0, None));
        assert_eq!(database.sessions().await, 1);
        if committing {
            cannot_commit(&database, lease).await;
        } else {
            assert_eq!(finished(lease, TransactionEnd::Rollback).await, SUSPECT);
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_preparation_sends_no_write_and_leaves_the_connection_reusable() {
    let database = insured().await;
    let runtime = lone(database.endpoint()).await;
    let lease = transaction(runtime.as_ref()).await;
    let missing = statement("delete from missing where id = ?", [Value::Int32(1)]);
    let writes = [note_claim(10, "noted"), missing, delete_claim(11)];
    let result = written(lease.as_ref(), &writes).await;
    assert_eq!(
        interrupted(&result),
        (vec![], 0, 3, Some("42P01".to_owned()))
    );
    assert_eq!(finished(lease, TransactionEnd::Rollback).await, RETURNED);
    let ran = "select is_called from write_log_position_seq";
    assert_eq!(database.query(ran).await, [[Some("f".to_owned())]]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_ended_while_a_write_waits_confirms_only_the_writes_before_it() {
    let database = insured().await;
    let runtime = lone(database.endpoint()).await;
    let lease = transaction(runtime.as_ref()).await;
    lock_claim(&database).await;
    let writes = [
        note_policy(1, "noted"),
        note_claim(10, "noted"),
        delete_claim(11),
    ];
    let ending = async {
        waiting(&database).await;
        database.terminate_sessions().await;
    };
    let (result, ()) = tokio::join!(written(lease.as_ref(), &writes), ending);
    database.query("rollback").await;
    assert_eq!(
        interrupted(&result),
        (vec!["1".to_owned()], 2, 0, Some("57P01".to_owned()))
    );
    let released = finished(lease, TransactionEnd::Rollback).await;
    assert_eq!(released, CLOSED);
    assert_eq!(stored(&database).await, UNCHANGED);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_already_closed_leaves_every_write_but_the_first_unsent() {
    let database = insured().await;
    let runtime = lone(database.endpoint()).await;
    let lease = transaction(runtime.as_ref()).await;
    let writes = [note_claim(10, "noted"), delete_claim(11), delete_claim(12)];
    for write in &writes {
        lease.execute_count(write).await.unwrap();
    }
    database.terminate_sessions().await;
    eventually("the client meeting its closed session", || async {
        let refused = lease.execute_count(&writes[0]).await;
        matches!(refused, Err(PortError::Database(error)) if error.native_code().is_none())
    })
    .await;
    let result = written(lease.as_ref(), &writes).await;
    assert_eq!(interrupted(&result), (vec![], 1, 2, None));
    cannot_commit(&database, lease).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_write_the_server_cancels_fails_as_its_own() {
    let database = insured().await;
    let runtime = lone(database.endpoint()).await;
    let lease = transaction(runtime.as_ref()).await;
    lock_claim(&database).await;
    let writes = [
        note_policy(1, "noted"),
        note_claim(10, "noted"),
        delete_claim(11),
    ];
    let cancelling = async {
        waiting(&database).await;
        let waiting = "select pg_cancel_backend(pid) from pg_stat_activity \
             where datname = current_database() and wait_event_type = 'Lock'";
        database.query(waiting).await;
    };
    let (result, ()) = tokio::join!(written(lease.as_ref(), &writes), cancelling);
    database.query("rollback").await;
    assert_eq!(complete(&result), ["1", "57014", "-"]);
    assert_eq!(finished(lease, TransactionEnd::Rollback).await, RETURNED);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dropped_invocation_leaves_its_connection_suspect_and_its_commit_refused() {
    let database = insured().await;
    let runtime = lone(database.endpoint()).await;
    let writes = [note_policy(1, "noted"), note_claim(10, "noted")];
    for committing in [false, true] {
        let lease = transaction(runtime.as_ref()).await;
        lock_claim(&database).await;
        {
            let writing = written(lease.as_ref(), &writes);
            tokio::select! {
                result = writing => panic!("the write should wait, not answer {result:?}"),
                () = waiting(&database) => {}
            }
        }
        database.query("rollback").await;
        if committing {
            cannot_commit(&database, lease).await;
        } else {
            assert_eq!(released(lease.release()).await, SUSPECT);
        }
    }
    let replacement = transaction(runtime.as_ref()).await;
    let result = written(replacement.as_ref(), &writes).await;
    assert_eq!(complete(&result), ["1", "1"]);
}
