use std::future::ready;

use parallax_core::{Bind, OrderedWriteResult, PortError, StatementOutcome, Value};
use tokio_postgres::Error;
use tokio_postgres::types::{ToSql, Type};

use super::super::statements::{Schedule, pipelined};
use super::super::tests::{client_answered, prepared, reported};
use super::{Reply, ordered_result};
use crate::codec::{Parameter, database_error};

const REFUSED: &str = "SERROR\0VERROR\0C23505\0";
const ABORTED: &str = "SERROR\0VERROR\0C25P02\0";

/// The driver's error for a failure the server reported with these `fields`.
async fn server(fields: &str) -> Error {
    let client = client_answered([reported(fields)]).await;
    let error = client.batch_execute("select 1").await.unwrap_err();
    assert!(error.as_db_error().is_some(), "{error:?}");
    error
}

/// The driver's error for an execution of a statement of one `bigint`
/// parameter with `binds`, which it never sends.
async fn unsent(binds: &[Bind]) -> Error {
    let client = client_answered([prepared(&Type::INT8)]).await;
    let statement = client.prepare("scripted").await.unwrap();
    let parameters: Vec<_> = binds.iter().map(Parameter::of).collect();
    let parameters: Vec<_> = parameters
        .iter()
        .map(|parameter| parameter as &(dyn ToSql + Sync))
        .collect();
    client.execute(&statement, &parameters).await.unwrap_err()
}

/// The encoder's refusal of a bind.
async fn unbound() -> Error {
    unsent(&[Bind::Scalar(Value::Int32(1))]).await
}

/// A failure of the driver's own, which proves nothing to its caller.
async fn opaque() -> Error {
    unsent(&[]).await
}

/// A result as its confirmed outcomes, each a count, a failure's SQLSTATE or
/// message, or a dash where it did not run, and, where it was interrupted, its
/// unconfirmed and unsent counts with the transport failure.
type Told = (Vec<String>, Option<(usize, usize, String)>);

fn told(error: &PortError) -> String {
    match error {
        PortError::Database(error) => error
            .native_code()
            .map_or_else(|| error.to_string(), str::to_owned),
        other => panic!("a database error, not {other:?}"),
    }
}

/// What an ordered invocation establishes whose every started position ends as
/// it is first polled, each as `ends` says.
async fn established(ends: Vec<Result<u64, Error>>) -> Told {
    let positions = pipelined(Schedule::Ordered, ends.into_iter().map(ready)).await;
    let replies = positions
        .into_iter()
        .map(|position| Reply::of(position, |error| PortError::Database(database_error(error))))
        .collect();
    let result = ordered_result(replies);
    let confirmed = result
        .confirmed_outcomes()
        .iter()
        .map(|outcome| match outcome {
            StatementOutcome::Affected(rows) => rows.to_string(),
            StatementOutcome::Failed(error) => told(error),
            StatementOutcome::NotExecuted => "-".to_owned(),
        })
        .collect();
    let interruption = match &result {
        OrderedWriteResult::Complete(_) => None,
        OrderedWriteResult::Interrupted {
            unconfirmed_count,
            unsent_count,
            error,
            ..
        } => Some((*unconfirmed_count, *unsent_count, told(error))),
    };
    (confirmed, interruption)
}

const BIND_REFUSED: &str = "database statement failed: error serializing parameter 0";
const MISCOUNTED: &str = "database statement failed: expected 1 parameters but got 0";

fn complete(confirmed: &[&str]) -> Told {
    (confirmed.iter().copied().map(str::to_owned).collect(), None)
}

fn interrupted(confirmed: &[&str], unconfirmed: usize, unsent: usize, error: &str) -> Told {
    let (confirmed, _) = complete(confirmed);
    (confirmed, Some((unconfirmed, unsent, error.to_owned())))
}

#[tokio::test]
async fn only_a_severity_no_language_changes_says_a_server_failure_is_the_statement_s_own() {
    for (fields, expected) in [
        ("SFATAL\0VERROR\0C23505\0", complete(&["1", "23505"])),
        (
            "SERROR\0VFATAL\0C57P01\0",
            interrupted(&["1"], 1, 0, "57P01"),
        ),
        (
            "SERROR\0VPANIC\0CXX000\0",
            interrupted(&["1"], 1, 0, "XX000"),
        ),
        (
            "SERROR\0VFATAL\0C25P02\0",
            interrupted(&["1"], 1, 0, "25P02"),
        ),
        ("SERROR\0C23505\0", interrupted(&["1"], 1, 0, "23505")),
    ] {
        let ends = vec![Ok(1), Err(server(fields).await)];
        assert_eq!(established(ends).await, expected, "{fields:?}");
    }
}

#[tokio::test]
async fn a_failure_the_server_did_not_report_confirms_nothing_from_its_statement_on() {
    let ends = vec![Ok(2), Err(opaque().await), Ok(1)];
    assert_eq!(
        established(ends).await,
        interrupted(&["2"], 2, 0, MISCOUNTED)
    );
    let ends = vec![Err(server(REFUSED).await), Err(opaque().await)];
    assert_eq!(
        established(ends).await,
        interrupted(&["23505"], 1, 0, MISCOUNTED)
    );
}

#[tokio::test]
async fn an_aborted_transaction_s_refusal_is_non_execution_only_behind_a_failure() {
    let behind = vec![
        Err(server(REFUSED).await),
        Err(server(ABORTED).await),
        Err(server(ABORTED).await),
    ];
    assert_eq!(established(behind).await, complete(&["23505", "-", "-"]));
    let first = vec![Err(server(ABORTED).await), Err(server(ABORTED).await)];
    assert_eq!(established(first).await, complete(&["25P02", "-"]));
}

#[tokio::test]
async fn a_refused_bind_is_its_statement_s_own_failure_unless_a_loss_comes_first() {
    let confirmed = vec![Ok(1), Err(unbound().await), Ok(1)];
    assert_eq!(
        established(confirmed).await,
        complete(&["1", BIND_REFUSED, "-"])
    );
    let last = vec![Ok(1), Err(unbound().await)];
    assert_eq!(established(last).await, complete(&["1", BIND_REFUSED]));
    let behind_a_loss = vec![Ok(1), Err(opaque().await), Err(unbound().await), Ok(1)];
    assert_eq!(
        established(behind_a_loss).await,
        interrupted(&["1"], 1, 2, MISCOUNTED)
    );
}

#[tokio::test]
async fn an_ended_session_leaves_the_statements_after_it_unsent() {
    let ends = vec![
        Ok(1),
        Err(server("SFATAL\0VFATAL\0C57P01\0").await),
        Ok(1),
        Ok(1),
    ];
    assert_eq!(established(ends).await, interrupted(&["1"], 1, 2, "57P01"));
}
