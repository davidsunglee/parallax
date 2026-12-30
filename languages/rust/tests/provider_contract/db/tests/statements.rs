mod common;

use std::error::Error;
use std::time::Duration;

use common::{
    RETURNED, WriterLeases, cells, column, database, eventually, finished, invalidated, open,
    released, statement,
};
use parallax_core::{
    AccessMode, CleanupCode, DatabaseErrorKind, IsolationLevel, NeutralType, PortConnection,
    PortError, ResultSet, Statement, TransactionEnd, TransactionMode, Value,
};
use parallax_fixture_db::{TcpRelay, TestDatabase};
use tokio::time::timeout;

const READ_ONLY: TransactionMode = TransactionMode {
    access: AccessMode::ReadOnly,
    isolation: IsolationLevel::ReadCommitted,
};

#[tokio::test(flavor = "multi_thread")]
async fn a_scalar_round_trips_and_the_lease_is_returned() {
    let database = database().await;
    let runtime = open(database.endpoint()).await.unwrap();
    let lease = runtime.login_source().lease(None).await.unwrap();
    let read = column(
        lease.as_ref(),
        "select cast(? as bigint)",
        [Value::Int64(42)],
        NeutralType::Int64,
    )
    .await
    .unwrap();
    assert_eq!(
        (
            read,
            released(lease.release()).await,
            runtime.dialect().name()
        ),
        (vec![Value::Int64(42)], RETURNED, "postgres")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_statement_answering_no_rows_reads_as_empty() {
    let database = database().await;
    let runtime = open(database.endpoint()).await.unwrap();
    let lease = runtime.login_source().lease(None).await.unwrap();
    let rows = lease
        .execute_rows(&statement("select 1 where false", []))
        .await
        .unwrap();
    assert!(rows.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn each_scalar_value_round_trips_through_its_type() {
    let database = database().await;
    let runtime = open(database.endpoint()).await.unwrap();
    let lease = runtime.login_source().lease(None).await.unwrap();
    let cases = [
        ("boolean", Value::Boolean(true), NeutralType::Boolean),
        ("integer", Value::Int32(-7), NeutralType::Int32),
        ("bigint", Value::Int64(1 << 40), NeutralType::Int64),
        ("real", Value::Float32(1.5), NeutralType::Float32),
        (
            "double precision",
            Value::Float64(-2.25),
            NeutralType::Float64,
        ),
        ("text", Value::String("Grüße".into()), NeutralType::String),
        ("text", Value::Null, NeutralType::String),
    ];
    let mut read = Vec::new();
    for (server_type, value, neutral_type) in &cases {
        let sql = format!("select cast(? as {server_type})");
        read.extend(
            column(lease.as_ref(), &sql, [value.clone()], *neutral_type)
                .await
                .unwrap(),
        );
    }
    let expected: Vec<_> = cases.into_iter().map(|(_, value, _)| value).collect();
    assert_eq!(read, expected);
}

#[tokio::test(flavor = "multi_thread")]
async fn placeholders_inside_quotes_are_literal_text() {
    let database = database().await;
    let runtime = open(database.endpoint()).await.unwrap();
    let lease = runtime.login_source().lease(None).await.unwrap();
    let rows = lease
        .execute_rows(&statement(
            r#"select '?', '%s', cast(? as text) as "who?""#,
            [Value::String("bound".into())],
        ))
        .await
        .unwrap();
    let row = rows.row(0);
    let cells: Vec<_> = (0..3)
        .map(|cell| row.value(cell, NeutralType::String).unwrap())
        .collect();
    assert_eq!(
        cells,
        [
            Value::String("?".into()),
            Value::String("%s".into()),
            Value::String("bound".into())
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_count_call_answers_the_rows_a_statement_affected() {
    let database = database().await;
    database
        .query("create table item (id integer primary key)")
        .await;
    let runtime = open(database.endpoint()).await.unwrap();
    let lease = runtime.login_source().lease(None).await.unwrap();
    let inserted = lease
        .execute_count(&statement(
            "insert into item (id) values (?), (?), (?)",
            [Value::Int32(1), Value::Int32(2), Value::Int32(3)],
        ))
        .await
        .unwrap();
    let deleted = lease
        .execute_count(&statement(
            "delete from item where id > ?",
            [Value::Int32(1)],
        ))
        .await
        .unwrap();
    assert_eq!((inserted, deleted), (3, 2));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cell_that_does_not_decode_as_asked_names_its_column() {
    let database = database().await;
    let runtime = open(database.endpoint()).await.unwrap();
    let lease = runtime.login_source().lease(None).await.unwrap();
    let rows = lease
        .execute_rows(&statement("select 1, 'one'", []))
        .await
        .unwrap();
    let refused = rows.row(0).value(1, NeutralType::Int64).unwrap_err();
    assert_eq!(
        (refused.column(), refused.neutral_type()),
        (1, NeutralType::Int64)
    );
    let wrong = PortError::Cell(rows.row(0).value(0, NeutralType::Date).unwrap_err());
    assert!(
        wrong
            .to_string()
            .starts_with("column 0 cannot be read as Date: ")
    );
    assert!(wrong.source().is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_unique_violation_carries_its_index_and_table() {
    let database = database().await;
    database
        .query("create table item (sku text constraint item_sku_key unique)")
        .await;
    let runtime = open(database.endpoint()).await.unwrap();
    let lease = runtime.login_source().lease(None).await.unwrap();
    let insert = statement(
        "insert into item (sku) values (?)",
        [Value::String("a".into())],
    );
    lease.execute_count(&insert).await.unwrap();
    let failure = lease.execute_count(&insert).await.unwrap_err();
    assert!(
        failure
            .to_string()
            .starts_with("database statement failed [23505]: duplicate key value")
            && failure.source().is_none(),
        "{failure}"
    );
    let PortError::Database(error) = failure else {
        panic!("a duplicate failed as {failure:?}");
    };
    let table = error
        .constraint_table()
        .map(|table| (table.schema().to_owned(), table.name().to_owned()));
    assert_eq!(
        (
            error.kind(),
            error.native_code(),
            error.violated_index(),
            table
        ),
        (
            Some(DatabaseErrorKind::UniqueViolation),
            Some("23505"),
            Some("item_sku_key"),
            Some(("public".to_owned(), "item".to_owned()))
        )
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_statement_leaves_the_connection_reusable() {
    let database = database().await;
    let runtime = open(database.endpoint().max_size(1)).await.unwrap();
    let lease = runtime.login_source().lease(None).await.unwrap();
    let before = common::backend(lease.as_ref()).await;
    let failure = lease
        .execute_rows(&statement("select * from missing_table", []))
        .await;
    let after_failure = common::backend(lease.as_ref()).await;
    let released = released(lease.release()).await;
    let next = runtime.login_source().lease(None).await.unwrap();
    assert_eq!(
        (
            failure.is_err(),
            after_failure == before,
            released,
            common::backend(next.as_ref()).await == before
        ),
        (true, true, RETURNED, true)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_count_call_the_server_cannot_prepare_reports_why() {
    let database = database().await;
    let runtime = open(database.endpoint()).await.unwrap();
    let lease = runtime.login_source().lease(None).await.unwrap();
    let failure = lease
        .execute_count(&statement("delete from missing_table", []))
        .await
        .unwrap_err();
    let PortError::Database(error) = failure else {
        panic!("a database error, not {failure:?}");
    };
    assert_eq!(
        (error.native_code(), released(lease.release()).await),
        (Some("42P01"), RETURNED)
    );
}

/// The integers each statement of a pipeline answered.
fn integers(answers: &[Box<dyn ResultSet>]) -> Vec<Vec<Value>> {
    answers
        .iter()
        .map(|rows| cells(rows.as_ref(), NeutralType::Int32).unwrap())
        .collect()
}

fn native_code<T>(outcome: Result<T, PortError>) -> Option<String> {
    match outcome.map(drop) {
        Err(PortError::Database(error)) => error.native_code().map(str::to_owned),
        other => panic!("a database error, not {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pipeline_answers_each_statement_s_own_rows_in_order() {
    let database = database().await;
    let runtime = open(database.endpoint()).await.unwrap();
    let lease = runtime.login_source().lease(None).await.unwrap();
    let series = |last| {
        statement(
            "select generate_series(1, cast(? as integer))",
            [Value::Int32(last)],
        )
    };
    let pipeline = [series(2), statement("select 7", []), series(0), series(1)];
    let answers = lease.execute_rows_pipeline(&pipeline).await.unwrap();
    assert_eq!(
        integers(&answers),
        [
            vec![Value::Int32(1), Value::Int32(2)],
            vec![Value::Int32(7)],
            vec![],
            vec![Value::Int32(1)],
        ]
    );
    let alone = lease.execute_rows_pipeline(&pipeline[..1]).await.unwrap();
    assert_eq!(integers(&alone), [[Value::Int32(1), Value::Int32(2)]]);
    assert_eq!(released(lease.release()).await, RETURNED);
}

/// A read that answers `value` once no other session holds the lock
/// [`answered_once_sent`] takes.
fn blocked(value: i32) -> Statement {
    statement(
        "select cast(? as integer) from pg_advisory_xact_lock(7)",
        [Value::Int32(value)],
    )
}

/// What `pipeline`, which opens with a [`blocked`] read, answers on `lease`,
/// holding that read's lock until the client has sent `text`.
async fn answered_once_sent(
    (database, relay): (&TestDatabase, &TcpRelay),
    lease: &dyn PortConnection,
    pipeline: &[Statement],
    text: &'static str,
) -> Vec<Vec<Value>> {
    database.query("select pg_advisory_lock(7)").await;
    relay.stall_at(text);
    let releasing = async {
        relay.stalled().await;
        relay.resume();
        eventually("the first statement waiting for its lock", || async {
            let waiting = "select 1 from pg_stat_activity \
                 where datname = current_database() and wait_event_type = 'Lock'";
            !database.query(waiting).await.is_empty()
        })
        .await;
        database.query("select pg_advisory_unlock(7)").await;
    };
    let (answers, ()) = tokio::join!(lease.execute_rows_pipeline(pipeline), releasing);
    integers(&answers.unwrap())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_prepared_pipeline_sends_its_last_execution_before_its_first_answers() {
    let database = database().await;
    let relay = database.relay().await;
    let endpoint = database.application_endpoint_through(&relay);
    let runtime = open(endpoint).await.unwrap();
    let lease = runtime.login_source().lease(None).await.unwrap();
    let ending = |marker: &str| {
        let length = "select length(cast(? as text))";
        [
            blocked(1),
            statement(length, [Value::String(marker.into())]),
        ]
    };
    lease
        .execute_rows_pipeline(&ending("prepared"))
        .await
        .unwrap();
    let answers = answered_once_sent(
        (&database, &relay),
        lease.as_ref(),
        &ending("the last bind"),
        "the last bind",
    )
    .await;
    assert_eq!(answers, [[Value::Int32(1)], [Value::Int32(13)]]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pipeline_prepares_a_later_statement_before_an_earlier_execution_answers() {
    let database = database().await;
    let relay = database.relay().await;
    let endpoint = database.application_endpoint_through(&relay);
    let runtime = open(endpoint).await.unwrap();
    let lease = runtime.login_source().lease(None).await.unwrap();
    lease.execute_rows(&blocked(0)).await.unwrap();
    let answers = answered_once_sent(
        (&database, &relay),
        lease.as_ref(),
        &[blocked(1), statement("select 2 as unprepared", [])],
        "unprepared",
    )
    .await;
    assert_eq!(answers, [[Value::Int32(1)], [Value::Int32(2)]]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pipeline_s_failure_is_the_first_in_its_order_prepared_or_not() {
    let database = database().await;
    let runtime = open(database.endpoint().max_size(1)).await.unwrap();
    let tenth = |divisor| statement("select 10 / cast(? as integer)", [Value::Int32(divisor)]);
    let missing = || statement("select * from missing_table", []);
    let mut met = Vec::new();
    for pipeline in [[tenth(0), missing()], [missing(), tenth(0)]] {
        let lease = runtime.login_source().lease(Some(READ_ONLY)).await.unwrap();
        lease.execute_rows(&tenth(5)).await.unwrap();
        met.push(native_code(lease.execute_rows_pipeline(&pipeline).await));
        let ended = finished(lease, TransactionEnd::Rollback).await;
        assert_eq!(ended, RETURNED);
    }
    assert_eq!(met, [Some("22012".to_owned()), Some("42P01".to_owned())]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bind_the_server_s_type_refuses_fails_a_pipeline_that_runs_to_its_end() {
    let database = database().await;
    database.query("create sequence reached").await;
    let runtime = open(database.endpoint()).await.unwrap();
    let lease = runtime.login_source().lease(None).await.unwrap();
    let failure = lease
        .execute_rows_pipeline(&[
            statement("select cast(? as bigint)", [Value::Int32(1)]),
            statement("select nextval('reached')", []),
        ])
        .await
        .map(drop)
        .unwrap_err();
    assert_eq!(
        failure.to_string(),
        "database statement failed: error serializing parameter 0"
    );
    assert_eq!(
        database.query("select is_called from reached").await,
        [[Some("t".to_owned())]]
    );
    assert_eq!(released(lease.release()).await, RETURNED);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_a_later_statement_ended_is_not_reused_though_an_earlier_one_is_reported() {
    let database = database().await;
    let runtime = open(database.endpoint()).await.unwrap();
    let lease = runtime.login_source().lease(None).await.unwrap();
    let quotient = |divisor| statement("select 1 / cast(? as integer)", [Value::Int32(divisor)]);
    // Prepared already, the division is executed before the other can be.
    lease.execute_rows(&quotient(1)).await.unwrap();
    let failure = lease
        .execute_rows_pipeline(&[
            quotient(0),
            statement("select pg_terminate_backend(pg_backend_pid())", []),
        ])
        .await;
    assert_eq!(native_code(failure), Some("22012".to_owned()));
    assert_eq!(
        released(lease.release()).await,
        invalidated(CleanupCode::StateUnreadable)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dropped_pipeline_leaves_its_connection_suspect() {
    let database = database().await;
    let runtime = open(database.endpoint()).await.unwrap();
    let lease = runtime.login_source().lease(None).await.unwrap();
    let pipeline = [
        statement("select 1", []),
        statement("select pg_sleep(30)", []),
    ];
    let abandoned = timeout(
        Duration::from_millis(100),
        lease.execute_rows_pipeline(&pipeline),
    )
    .await;
    assert!(abandoned.is_err());
    assert_eq!(
        released(lease.release()).await,
        invalidated(CleanupCode::Suspect)
    );
}
