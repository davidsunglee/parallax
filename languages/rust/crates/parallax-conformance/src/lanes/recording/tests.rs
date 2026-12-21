use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};

use parallax::Value;
use parallax_core::{PortConnection, Statement};

use super::{Ledger, RecordingConnection};
use crate::lanes::standin::{RefusingConnection, Standin, StandinConnection};
use crate::wire::Cell;

/// How many rows each statement of `pipeline` answers through a connection
/// recording over `inner` into `ledger`, or none where the pipeline fails.
fn answered(
    inner: impl PortConnection + 'static,
    ledger: &Arc<Ledger>,
    pipeline: &[Statement],
) -> Option<Vec<usize>> {
    let connection = RecordingConnection::over(Box::new(inner), ledger, false);
    let executing = pin!(connection.execute_rows_pipeline(pipeline));
    let Poll::Ready(answers) = executing.poll(&mut Context::from_waker(Waker::noop())) else {
        unreachable!("an offline connection answers at once");
    };
    Some(answers.ok()?.iter().map(|rows| rows.len()).collect())
}

/// The statement and row count of each call `ledger` holds.
fn recorded(ledger: &Ledger) -> Vec<(Statement, Option<u64>)> {
    let calls = ledger.since(0).into_iter();
    calls.map(|call| (call.statement, call.rows)).collect()
}

fn statements() -> [Statement; 2] {
    ["select 1", "select 2"].map(|sql| Statement::new(sql, Vec::new()))
}

#[test]
fn a_pipeline_is_recorded_as_a_call_per_statement_with_its_own_rows() {
    let (standin, ledger) = (Arc::new(Standin::default()), Arc::default());
    let row = || vec![Cell::Value(Value::Int64(1))];
    standin.queue(vec![row(), row()]);
    standin.queue(Vec::new());
    let answered = answered(StandinConnection(standin), &ledger, &statements());
    assert_eq!(answered, Some(vec![2, 0]));
    let [first, second] = statements();
    assert_eq!(recorded(&ledger), [(first, Some(2)), (second, Some(0))]);
}

#[test]
fn a_pipeline_that_fails_is_recorded_all_the_same() {
    let ledger = Arc::default();
    assert_eq!(answered(RefusingConnection, &ledger, &statements()), None);
    let [first, second] = statements();
    assert_eq!(recorded(&ledger), [(first, None), (second, None)]);
}
