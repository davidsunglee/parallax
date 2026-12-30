use std::num::NonZeroUsize;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use parallax_core::OrderedWriteResult::{self, Complete, Interrupted};
use parallax_core::{
    AccessMode, CleanupCode, ConnectionAcquisitionError, ConnectionAcquisitionReason,
    ConnectionReleaseDisposition, ConnectionReleaseOutcome, ConnectionSource, DatabaseAdapter,
    EndedTransaction, EndingFuture, IsolationLevel, OrderedWriteFuture, OrderedWriteTransport,
    PendingConnectionRelease, PortConnection, PortError, PortFuture, ReadPolicy,
    ResourceReportSink, ResultSet, Statement, StatementOutcome, TransactionEnd, TransactionMode,
    TransactionOpening,
};

use super::super::standin::{OfflineAdapter, RefusingConnection};
use super::{Armed, Fault, FaultingAdapter, FaultingConnection, Refusal};
use crate::case::Case;

const DEADLOCK: Fault = Fault::Write(Refusal::Deadlock);

/// A connection whose every write affects one row, and which keeps the SQL
/// presented to it.
#[derive(Clone, Default)]
struct Recording {
    presented: Arc<Mutex<Vec<String>>>,
    /// Whether it holds an ordered write transport.
    ordered: bool,
    /// Whether its transport is lost after the first statement of an ordered
    /// write.
    lost: bool,
    /// Whether its transactions fail to end as asked.
    unended: bool,
    /// Why releasing it disposes of it, where it does.
    unfit: Option<CleanupCode>,
}

impl Recording {
    fn ordered() -> Self {
        Self {
            ordered: true,
            ..Self::default()
        }
    }

    fn present(&self, statements: &[Statement]) {
        let sql = statements.iter().map(|one| one.sql().to_string());
        self.presented.lock().unwrap().extend(sql);
    }

    fn presented(&self) -> Vec<String> {
        std::mem::take(&mut *self.presented.lock().unwrap())
    }
}

/// A failure of the connection, which no fault injects.
fn lost() -> PortError {
    PortError::Acquisition(ConnectionAcquisitionError::new(
        ConnectionAcquisitionReason::Unavailable,
        None,
    ))
}

impl PortConnection for Recording {
    fn execute_rows<'a>(&'a self, _: &'a Statement) -> PortFuture<'a, Box<dyn ResultSet>> {
        unreachable!("no test reads")
    }

    fn execute_rows_pipeline<'a>(
        &'a self,
        _: &'a [Statement],
    ) -> PortFuture<'a, Vec<Box<dyn ResultSet>>> {
        unreachable!("no test reads")
    }

    fn execute_count<'a>(&'a self, statement: &'a Statement) -> PortFuture<'a, u64> {
        self.present(std::slice::from_ref(statement));
        Box::pin(async { Ok(1) })
    }

    fn ordered_write_transport(&self) -> Option<&dyn OrderedWriteTransport> {
        self.ordered.then_some(self as &dyn OrderedWriteTransport)
    }

    fn release(self: Box<Self>) -> PendingConnectionRelease {
        let outcome = self
            .unfit
            .map_or_else(ConnectionReleaseOutcome::returned, |code| {
                ConnectionReleaseOutcome::invalidated(code.into())
            });
        PendingConnectionRelease::settled(outcome, &ResourceReportSink::inert())
    }

    fn finish(self: Box<Self>, _: TransactionEnd) -> EndingFuture {
        let result = if self.unended { Err(lost()) } else { Ok(()) };
        let release = self.release();
        Box::pin(async move { EndedTransaction { result, release } })
    }
}

impl OrderedWriteTransport for Recording {
    fn execute_ordered_writes<'a>(&'a self, statements: &'a [Statement]) -> OrderedWriteFuture<'a> {
        self.present(statements);
        let affected = |count| vec![StatementOutcome::Affected(1); count];
        let result = if self.lost {
            Interrupted {
                confirmed: affected(1),
                unconfirmed_count: 1,
                unsent_count: statements.len() - 2,
                error: lost(),
            }
        } else {
            Complete(affected(statements.len()))
        };
        Box::pin(async move { result })
    }
}

/// The connection of each attempt of one invocation under `fault`, over `inner`.
fn attempts(
    fault: Fault,
    every_attempt: bool,
    inner: &Recording,
) -> impl Iterator<Item = Box<FaultingConnection>> {
    let armed = Arc::new(Armed {
        fault,
        every_attempt,
        struck: AtomicBool::new(false),
    });
    let inner = inner.clone();
    std::iter::repeat_with(move || {
        Box::new(FaultingConnection {
            inner: Box::new(inner.clone()),
            armed: Arc::clone(&armed),
            sink: ResourceReportSink::inert(),
            wrote: AtomicBool::new(false),
        })
    })
}

fn statements<const N: usize>(sql: [&str; N]) -> [Statement; N] {
    sql.map(|sql| Statement::new(sql, Vec::new()))
}

/// What `result` states of each statement: how many rows it affected, the code
/// it was refused under, or that it did not run or is not known to have.
fn told(result: &OrderedWriteResult) -> Vec<String> {
    let confirmed = result
        .confirmed_outcomes()
        .iter()
        .map(|outcome| match outcome {
            StatementOutcome::Affected(rows) => rows.to_string(),
            StatementOutcome::Failed(refusal) => code(refusal),
            StatementOutcome::NotExecuted => "unrun".to_owned(),
        });
    let mut told: Vec<_> = confirmed.collect();
    if let Interrupted {
        unconfirmed_count,
        unsent_count,
        ..
    } = result
    {
        told.extend(vec!["unconfirmed".to_owned(); *unconfirmed_count]);
        told.extend(vec!["unsent".to_owned(); *unsent_count]);
    }
    told
}

fn code(refusal: &PortError) -> String {
    match refusal {
        PortError::Database(refused) => refused.native_code().unwrap().to_owned(),
        other => panic!("{other:?}"),
    }
}

/// The fault the corpus case `id` states.
fn stated(id: &str) -> Fault {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..");
    let case = Case::identified(&root.canonicalize().unwrap(), id).unwrap();
    Fault::of(&case).unwrap().unwrap()
}

/// The login source of an adapter whose every attempt meets `fault`, over a
/// connection that opens every transaction and refuses every statement.
async fn source_under(fault: Fault) -> Arc<dyn ConnectionSource> {
    let adapter = FaultingAdapter::new(OfflineAdapter(RefusingConnection), fault, false);
    let port = adapter.open(NonZeroUsize::MIN, ResourceReportSink::inert());
    port.await.unwrap().login_source()
}

/// The opening of a transaction, which tells `checked_out` of its checkout.
fn opening(checked_out: &(dyn Fn() + Send + Sync)) -> TransactionOpening<'_> {
    let mode = TransactionMode {
        access: AccessMode::ReadOnly,
        isolation: IsolationLevel::ReadCommitted,
    };
    TransactionOpening { mode, checked_out }
}

async fn ordered(connection: &FaultingConnection, statements: &[Statement]) -> Vec<String> {
    let transport = connection.ordered_write_transport().unwrap();
    told(&transport.execute_ordered_writes(statements).await)
}

#[tokio::test]
async fn an_ordered_write_settles_each_statement_after_the_one_struck() {
    let whole = Recording::ordered();
    let interrupted = Recording {
        lost: true,
        ..Recording::ordered()
    };
    let writes = statements(["a", "b", "c", "d"]);
    for (fault, inner, count, settled, presented) in [
        (
            DEADLOCK,
            &whole,
            3,
            &["40P01", "unrun", "unrun"][..],
            &[][..],
        ),
        (Fault::Conflict, &whole, 3, &["0", "1", "1"], &["b", "c"]),
        (Fault::Conflict, &whole, 1, &["0"], &[]),
        (
            Fault::Conflict,
            &interrupted,
            4,
            &["0", "1", "unconfirmed", "unsent"],
            &["b", "c", "d"],
        ),
    ] {
        let struck = attempts(fault, true, inner).next().unwrap();
        assert_eq!(
            ordered(&struck, &writes[..count]).await,
            settled,
            "{fault:?}"
        );
        assert_eq!(inner.presented(), presented, "{fault:?}");
    }
}

#[tokio::test]
async fn a_fault_strikes_the_first_write_once_or_in_every_attempt() {
    let [lone] = statements(["lone"]);
    let pair = statements(["a", "b"]);
    for every_attempt in [false, true] {
        let inner = Recording::ordered();
        let mut attempts = attempts(DEADLOCK, every_attempt, &inner);
        let first = attempts.next().unwrap();
        let struck = first.execute_count(&lone).await.unwrap_err();
        assert_eq!(code(&struck), "40P01");
        assert_eq!(ordered(&first, &pair).await, ["1", "1"]);
        assert_eq!(first.execute_count(&lone).await.unwrap(), 1);
        assert_eq!(inner.presented(), ["a", "b", "lone"]);

        let second = attempts.next().unwrap();
        let settled: &[_] = if every_attempt {
            &["40P01", "unrun"]
        } else {
            &["1", "1"]
        };
        assert_eq!(ordered(&second, &pair).await, settled);
        assert_eq!(second.execute_count(&lone).await.unwrap(), 1);
    }
}

#[tokio::test]
async fn a_connection_whose_fault_meets_no_write_presents_each_as_given() {
    let writes = statements(["a", "b"]);
    for fault in [Fault::SetUp("0A000"), Fault::Acquisition, Fault::Release] {
        let inner = Recording::ordered();
        let connection = attempts(fault, true, &inner).next().unwrap();
        assert_eq!(connection.execute_count(&writes[0]).await.unwrap(), 1);
        assert_eq!(ordered(&connection, &writes).await, ["1", "1"]);
        assert_eq!(inner.presented(), ["a", "a", "b"]);
    }
    let plain = attempts(DEADLOCK, true, &Recording::default()).next();
    assert!(plain.unwrap().ordered_write_transport().is_none());
}

#[tokio::test]
async fn only_a_commit_that_gave_its_connection_back_goes_unconfirmed() {
    const RETURNED: (ConnectionReleaseDisposition, Option<CleanupCode>) =
        (ConnectionReleaseDisposition::Returned, None);
    let whole = Recording::default();
    let unended = Recording {
        unended: true,
        ..Recording::default()
    };
    let unfit = Recording {
        unfit: Some(CleanupCode::NotIdle),
        ..Recording::default()
    };
    let severed = Recording {
        unended: true,
        unfit: Some(CleanupCode::StateUnreadable),
        ..Recording::default()
    };
    let unconfirmed = (
        ConnectionReleaseDisposition::Unconfirmed,
        Some(CleanupCode::HandoffFailed),
    );
    let invalidated = |code| (ConnectionReleaseDisposition::Invalidated, Some(code));
    let not_idle = invalidated(CleanupCode::NotIdle);
    let unreadable = invalidated(CleanupCode::StateUnreadable);
    for (fault, inner, end, established) in [
        (Fault::Release, &whole, TransactionEnd::Commit, unconfirmed),
        (Fault::Release, &whole, TransactionEnd::Rollback, RETURNED),
        (Fault::Release, &unended, TransactionEnd::Commit, RETURNED),
        (Fault::Release, &unfit, TransactionEnd::Commit, not_idle),
        (Fault::Release, &severed, TransactionEnd::Commit, unreadable),
        (DEADLOCK, &whole, TransactionEnd::Commit, RETURNED),
    ] {
        let connection = attempts(fault, true, inner).next().unwrap();
        let EndedTransaction { result, release } = connection.finish(end).await;
        let release = release.await;
        assert_eq!(result.is_err(), inner.unended, "{fault:?}: {end:?}");
        let released = (release.disposition(), release.problems().next());
        assert_eq!(released, established, "{fault:?}: {end:?}");
    }
}

#[tokio::test]
async fn a_case_s_work_fault_answers_a_write_under_the_code_of_its_name() {
    let [write] = statements(["write"]);
    for (id, answered) in [
        ("m-auto-retry-021", Err("40001")),
        ("m-execution-lifecycle-005", Err("40P01")),
        ("m-execution-lifecycle-016", Err("55P03")),
        ("m-concurrency-010", Ok(0)),
    ] {
        let source = source_under(stated(id)).await;
        let granted = source.acquire(ReadPolicy::WriterOnly, Some(opening(&|| {})));
        let connection = granted.await.ok().unwrap().connection;
        let met = connection.execute_count(&write).await;
        let met = met.map_err(|refusal| code(&refusal));
        assert_eq!(met, answered.map_err(str::to_owned), "{id}");
    }
}

#[tokio::test]
async fn only_an_acquisition_that_opens_a_transaction_is_stopped() {
    let isolation = "[22023]: injected by the case";
    let access_mode = "[0A000]: injected by the case";
    let unfit = "the connection could not be prepared";
    for (id, failed) in [
        ("m-execution-lifecycle-008", isolation),
        ("m-execution-005", access_mode),
        ("m-execution-lifecycle-009", unfit),
    ] {
        let fault = stated(id);
        let source = source_under(fault).await;
        let read = source.acquire(ReadPolicy::WriterOnly, None).await;
        assert!(read.is_ok(), "{id}");
        let checked_out = AtomicBool::new(false);
        let told = || checked_out.store(true, Ordering::SeqCst);
        let stopped = source.acquire(ReadPolicy::WriterOnly, Some(opening(&told)));
        let failure = stopped.await.err().unwrap().failure;
        assert!(failure.release.is_some(), "{id}");
        // The connection this one opens on tells of no checkout itself.
        let told = fault != Fault::Acquisition;
        assert_eq!(checked_out.into_inner(), told, "{id}");
        let error = failure.error.to_string();
        assert!(error.contains(failed), "{id}: {error}");
    }
}
