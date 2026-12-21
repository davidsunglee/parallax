use std::pin::pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

use parallax::Value;
use parallax_core::{
    Bind, DatabaseError, Dialect, NativeFailure, OrderedWriteFuture, OrderedWriteResult,
    OrderedWriteTransport, PendingRelease, PortConnection, PortError, PortFuture, ResultSet,
    Statement, StatementOutcome, TransactionEnd,
};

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

/// A connection that holds ordered write transport, keeps what each ordered
/// invocation presented and answers it `result`. Nothing else may reach it.
struct OrderedSpy {
    presented: Arc<Mutex<Vec<Vec<Statement>>>>,
    result: OrderedWriteResult,
}

impl PortConnection for OrderedSpy {
    fn execute_rows<'a>(&'a self, _: &'a Statement) -> PortFuture<'a, Box<dyn ResultSet>> {
        unreachable!("an ordered invocation is forwarded whole")
    }

    fn execute_rows_pipeline<'a>(
        &'a self,
        _: &'a [Statement],
    ) -> PortFuture<'a, Vec<Box<dyn ResultSet>>> {
        unreachable!("an ordered invocation is forwarded whole")
    }

    fn execute_count<'a>(&'a self, _: &'a Statement) -> PortFuture<'a, u64> {
        unreachable!("an ordered invocation is forwarded whole")
    }

    fn ordered_write_transport(&self) -> Option<&dyn OrderedWriteTransport> {
        Some(self)
    }

    fn release(self: Box<Self>) -> PendingRelease {
        unreachable!("the decorator outlives the test")
    }

    fn finish(self: Box<Self>, _: TransactionEnd) -> PortFuture<'static, PendingRelease> {
        unreachable!("the decorator outlives the test")
    }
}

impl OrderedWriteTransport for OrderedSpy {
    fn execute_ordered_writes<'a>(&'a self, statements: &'a [Statement]) -> OrderedWriteFuture<'a> {
        self.presented.lock().unwrap().push(statements.to_vec());
        let result = self.result.clone();
        Box::pin(async move { result })
    }
}

fn failure(code: &str) -> PortError {
    PortError::Database(DatabaseError::classify(
        &Dialect::POSTGRES,
        NativeFailure {
            code: Some(code),
            message: "scripted",
            constraint: None,
            schema: None,
            table: None,
        },
    ))
}

/// Presents `writes` in one ordered invocation through a connection recording
/// into `ledger` over a spy answering `result`, and answers what the spy was
/// presented and what the decorator answered.
fn presented(
    result: OrderedWriteResult,
    ledger: &Arc<Ledger>,
    writes: &[Statement],
) -> (Vec<Vec<Statement>>, OrderedWriteResult) {
    let presented = Arc::default();
    let spy = OrderedSpy {
        presented: Arc::clone(&presented),
        result,
    };
    let connection = RecordingConnection::over(Box::new(spy), ledger, false);
    let transport = connection.ordered_write_transport().unwrap();
    let executing = pin!(transport.execute_ordered_writes(writes));
    let Poll::Ready(answered) = executing.poll(&mut Context::from_waker(Waker::noop())) else {
        unreachable!("the spy answers at once");
    };
    let presented = std::mem::take(&mut *presented.lock().unwrap());
    (presented, answered)
}

fn writes<const N: usize>() -> [Statement; N] {
    std::array::from_fn(|index| {
        let binds = vec![Bind::Scalar(Value::Int64(i64::try_from(index).unwrap()))];
        Statement::new(format!("delete from px.table_{index} where id = ?"), binds)
    })
}

#[test]
fn ordered_writes_are_offered_exactly_where_the_inner_connection_offers_them() {
    let ledger = Arc::default();
    let absent = RecordingConnection::over(Box::new(RefusingConnection), &ledger, false);
    assert!(absent.ordered_write_transport().is_none());
    let spy = OrderedSpy {
        presented: Arc::default(),
        result: OrderedWriteResult::Complete(Vec::new()),
    };
    let present = RecordingConnection::over(Box::new(spy), &ledger, false);
    assert!(present.ordered_write_transport().is_some());
}

#[test]
fn an_ordered_invocation_is_forwarded_once_unchanged_and_its_result_answered_unchanged() {
    let writes = writes::<5>();
    let result = OrderedWriteResult::Interrupted {
        confirmed: vec![
            StatementOutcome::Affected(1),
            StatementOutcome::Failed(failure("23505")),
            StatementOutcome::NotExecuted,
        ],
        unconfirmed_count: 1,
        unsent_count: 1,
        error: failure("08006"),
    };
    let (presented, answered) = presented(result.clone(), &Arc::default(), &writes);
    assert_eq!(presented, [writes]);
    assert_eq!(format!("{answered:?}"), format!("{result:?}"));
}

#[test]
fn an_ordered_invocation_is_recorded_as_a_call_per_statement_with_each_confirmed_count() {
    let writes = writes::<4>();
    let ledger = Arc::default();
    let failed = OrderedWriteResult::Complete(vec![
        StatementOutcome::Affected(1),
        StatementOutcome::Affected(0),
        StatementOutcome::Failed(failure("23505")),
        StatementOutcome::NotExecuted,
    ]);
    presented(failed, &ledger, &writes);
    let interrupted = OrderedWriteResult::Interrupted {
        confirmed: vec![StatementOutcome::Affected(2)],
        unconfirmed_count: 2,
        unsent_count: 1,
        error: failure("08006"),
    };
    presented(interrupted, &ledger, &writes);
    let rows = [[Some(1), Some(0), None, None], [Some(2), None, None, None]];
    let expected: Vec<_> = rows
        .into_iter()
        .flat_map(|rows| writes.clone().into_iter().zip(rows))
        .collect();
    assert_eq!(recorded(&ledger), expected);
}
