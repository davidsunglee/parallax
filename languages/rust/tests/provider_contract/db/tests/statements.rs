mod common;

use std::error::Error;

use common::{column, database, open, statement};
use parallax_core::{Category, NeutralType, PortError, ReleaseOutcome, Value};

#[tokio::test(flavor = "multi_thread")]
async fn a_scalar_round_trips_and_the_lease_is_returned() {
    let database = database().await;
    let runtime = open(database.endpoint()).await.unwrap();
    let lease = runtime.login_source().acquire(None).await.unwrap();
    let read = column(
        lease.as_ref(),
        "select cast(? as bigint)",
        [Value::Int64(42)],
        NeutralType::Int64,
    )
    .await
    .unwrap();
    assert_eq!(
        (read, lease.release().await, runtime.dialect().name()),
        (vec![Value::Int64(42)], ReleaseOutcome::Returned, "postgres")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_statement_answering_no_rows_reads_as_empty() {
    let database = database().await;
    let runtime = open(database.endpoint()).await.unwrap();
    let lease = runtime.login_source().acquire(None).await.unwrap();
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
    let lease = runtime.login_source().acquire(None).await.unwrap();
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
    let lease = runtime.login_source().acquire(None).await.unwrap();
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
    let lease = runtime.login_source().acquire(None).await.unwrap();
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
    let lease = runtime.login_source().acquire(None).await.unwrap();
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
    let lease = runtime.login_source().acquire(None).await.unwrap();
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
            error.category(),
            error.native_code(),
            error.violated_index(),
            table
        ),
        (
            Some(Category::UniqueViolation),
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
    let lease = runtime.login_source().acquire(None).await.unwrap();
    let before = common::backend(lease.as_ref()).await;
    let failure = lease
        .execute_rows(&statement("select * from missing_table", []))
        .await;
    let after_failure = common::backend(lease.as_ref()).await;
    let released = lease.release().await;
    let next = runtime.login_source().acquire(None).await.unwrap();
    assert_eq!(
        (
            failure.is_err(),
            after_failure == before,
            released,
            common::backend(next.as_ref()).await == before
        ),
        (true, true, ReleaseOutcome::Returned, true)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_count_call_the_server_cannot_prepare_reports_why() {
    let database = database().await;
    let runtime = open(database.endpoint()).await.unwrap();
    let lease = runtime.login_source().acquire(None).await.unwrap();
    let failure = lease
        .execute_count(&statement("delete from missing_table", []))
        .await
        .unwrap_err();
    let PortError::Database(error) = failure else {
        panic!("a database error, not {failure:?}");
    };
    assert_eq!(
        (error.native_code(), lease.release().await),
        (Some("42P01"), ReleaseOutcome::Returned)
    );
}
