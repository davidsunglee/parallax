use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use parallax_core::OrderedWriteResult::{self, Complete, Interrupted};
use parallax_core::{
    AccessMode, AcquisitionError, AcquisitionReason, CleanupCode, DatabaseAdapter,
    EndedTransaction, EndingFuture, IsolationLevel, OrderedWriteFuture, OrderedWriteTransport,
    PendingRelease, PortConnection, PortError, PortFuture, ReadPolicy, ReleaseDisposition,
    ReleaseOutcome, ResourceReportSink, ResultSet, Statement, StatementOutcome, TransactionEnd,
    TxnMode, TxnOpening,
};

use super::super::standin::{OfflineAdapter, RefusingConnection};
use super::{Armed, Fault, FaultingAdapter, FaultingConnection, Refusal};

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
    /// Whether its transactions fail to end, which has it disposed of.
    unended: bool,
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
    PortError::Acquisition(AcquisitionError::new(AcquisitionReason::Unavailable, None))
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

    fn release(self: Box<Self>) -> PendingRelease {
        let outcome = if self.unended {
            ReleaseOutcome::invalidated(CleanupCode::NotIdle.into())
        } else {
            ReleaseOutcome::returned()
        };
        PendingRelease::settled(outcome, &ResourceReportSink::inert())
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
async fn only_a_release_that_gave_its_connection_back_goes_unconfirmed() {
    let unended = Recording {
        unended: true,
        ..Recording::default()
    };
    for (fault, inner, ends, disposition, code) in [
        (
            Fault::Release,
            Recording::default(),
            true,
            ReleaseDisposition::Unconfirmed,
            Some(CleanupCode::HandoffFailed),
        ),
        (
            Fault::Release,
            unended,
            false,
            ReleaseDisposition::Invalidated,
            Some(CleanupCode::NotIdle),
        ),
        (
            DEADLOCK,
            Recording::default(),
            true,
            ReleaseDisposition::Returned,
            None,
        ),
    ] {
        let connection = attempts(fault, true, &inner).next().unwrap();
        let EndedTransaction { result, release } = connection.finish(TransactionEnd::Commit).await;
        let release = release.await;
        assert_eq!(result.is_ok(), ends, "{disposition:?}");
        assert_eq!(release.disposition(), disposition);
        assert_eq!(release.problems().next(), code);
    }
}

#[tokio::test]
async fn only_an_acquisition_that_opens_a_transaction_is_stopped() {
    let mode = TxnMode {
        access: AccessMode::ReadOnly,
        isolation: IsolationLevel::ReadCommitted,
    };
    let refused = "[22023]: injected by the case";
    let unfit = "the connection could not be prepared";
    for (fault, stated) in [
        (Fault::SetUp("22023"), refused),
        (Fault::Acquisition, unfit),
    ] {
        let inner = OfflineAdapter(RefusingConnection);
        let adapter = FaultingAdapter::new(inner, fault, false);
        let port = adapter
            .open(NonZeroUsize::MIN, ResourceReportSink::inert())
            .await;
        let source = port.unwrap().login_source();
        let read = source.acquire(ReadPolicy::WriterOnly, None).await;
        assert!(read.is_ok(), "{fault:?}");
        let checked_out = AtomicBool::new(false);
        let opening = TxnOpening {
            mode,
            checked_out: &|| checked_out.store(true, Ordering::SeqCst),
        };
        let stopped = source.acquire(ReadPolicy::WriterOnly, Some(opening)).await;
        let failure = stopped.err().unwrap().failure;
        assert!(failure.release.is_some(), "{fault:?}");
        // The connection this one opens on tells of no checkout itself.
        let told = fault != Fault::Acquisition;
        assert_eq!(checked_out.into_inner(), told, "{fault:?}");
        let error = failure.error.to_string();
        assert!(error.contains(stated), "{fault:?}: {error}");
    }
}
