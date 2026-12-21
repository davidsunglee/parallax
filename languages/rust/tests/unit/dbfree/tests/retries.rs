//! A transaction's attempts against a scripted port: the faults and the
//! order of cleanup and waiting that the shipped adapter cannot produce on
//! demand.

use std::collections::VecDeque;
use std::future::{Future, pending};
use std::num::NonZeroUsize;
use std::pin::{Pin, pin};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use parallax_core::{
    AccessMode, AcquisitionError, AcquisitionFuture, AcquisitionReason, AttributeDeclaration,
    Binding, Category, ConnectionSource, DatabaseAdapter, DatabaseAuthorization, DatabaseError,
    DatabasePort, DeclaredRoutes, Dialect, Edition, EntityDeclaration, EntityIdentity, Error,
    ErrorKind, FailedAcquisition, IsolationLevel, Location, ModelSelection, NativeFailure,
    NeutralType, ObjectQuery, PendingRelease, PortConnection, PortError, PortFuture, Predicate,
    PrimaryKeyGeneration, ReadPlan, ReadPolicy, ReleaseOutcome, ResultSet, RetryPolicy, Route,
    RouteCapabilities, RouteFailure, Runtime, ServingModel, StandaloneRead, Statement, TaskId,
    TransactionEnd, TransactionError, TxnAttempt, TxnMode, TxnOptions, acquire_routed, form_model,
};

/// A failure a scripted step answers with.
#[derive(Clone, Copy)]
enum Fault {
    /// A database failure with this SQLSTATE.
    Sqlstate(&'static str),
    /// No connection could be had in time.
    Starved,
    /// No server answered.
    Unreached,
}

impl Fault {
    fn port_error(self) -> PortError {
        match self {
            Self::Sqlstate(code) => PortError::Database(DatabaseError::classify(
                &Dialect::POSTGRES,
                NativeFailure {
                    code: Some(code),
                    message: "scripted",
                    constraint: None,
                    schema: None,
                    table: None,
                },
            )),
            Self::Starved => {
                PortError::Acquisition(AcquisitionError::new(AcquisitionReason::Timeout, None))
            }
            Self::Unreached => {
                PortError::Acquisition(AcquisitionError::new(AcquisitionReason::Unavailable, None))
            }
        }
    }
}

/// What each port operation answers, in turn, and every operation the port
/// saw, in order. An operation with no scripted answer left succeeds.
#[derive(Default)]
struct Script {
    acquire: Mutex<VecDeque<Fault>>,
    begin: Mutex<VecDeque<Option<Fault>>>,
    rows: Mutex<VecDeque<Fault>>,
    finish: Mutex<VecDeque<Option<Fault>>>,
    /// What the reader serves, where the port declares one.
    reader: Option<RouteCapabilities>,
    /// Whether a wait never completes.
    waits_forever: bool,
    log: Mutex<Vec<String>>,
}

impl Script {
    fn note(&self, event: impl Into<String>) {
        self.log.lock().unwrap().push(event.into());
    }

    fn log(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }

    fn next<T>(queue: &Mutex<VecDeque<T>>) -> Option<T> {
        queue.lock().unwrap().pop_front()
    }
}

/// A script of a port whose reader begins a read-only transaction at `levels`.
fn reading_at(levels: &'static [IsolationLevel]) -> Script {
    Script {
        reader: Some(RouteCapabilities {
            read_only_isolation: levels,
        }),
        ..Script::default()
    }
}

struct Scripted(Arc<Script>);

impl DatabaseAdapter for Scripted {
    fn dialect(&self) -> &'static Dialect {
        &Dialect::POSTGRES
    }

    fn open(&self, _: NonZeroUsize) -> PortFuture<'_, Box<dyn DatabasePort>> {
        let port: Box<dyn DatabasePort> = Box::new(ScriptedPort(Arc::clone(&self.0)));
        Box::pin(async move { Ok(port) })
    }
}

struct ScriptedPort(Arc<Script>);

impl DatabasePort for ScriptedPort {
    fn dialect(&self) -> &'static Dialect {
        &Dialect::POSTGRES
    }

    fn declared_routes(&self) -> DeclaredRoutes {
        DeclaredRoutes {
            reader: self.0.reader,
        }
    }

    fn login_identity(&self) -> Arc<str> {
        "scripted".into()
    }

    fn login_source(&self) -> Arc<dyn ConnectionSource> {
        Arc::new(ScriptedSource(Arc::clone(&self.0)))
    }

    fn principal_source(
        &self,
        _: DatabaseAuthorization,
    ) -> Result<Arc<dyn ConnectionSource>, PortError> {
        unreachable!("these attempts run under the login")
    }

    fn acquire_for_reservation(&self) -> PortFuture<'_, Box<dyn PortConnection>> {
        unreachable!("no transaction here allocates a key")
    }

    fn current_task(&self) -> Option<TaskId> {
        None
    }

    fn wait(&self, _: Duration) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        self.0.note("wait");
        let waited = Waited {
            script: Arc::clone(&self.0),
            armed: true,
        };
        Box::pin(async move {
            if waited.script.waits_forever {
                pending::<()>().await;
            }
            waited.completed();
        })
    }

    fn close(&self) {}
}

struct ScriptedSource(Arc<Script>);

impl ScriptedSource {
    fn acquired(
        &self,
        route: Route,
        transaction: Option<TxnMode>,
    ) -> Result<Box<dyn PortConnection>, PortError> {
        self.0.note(match route {
            Route::Writer => "acquire",
            Route::Reader => "acquire from the reader",
        });
        if let Some(fault) = Script::next(&self.0.acquire) {
            return Err(fault.port_error());
        }
        if transaction.is_some() {
            self.0.note("begin");
            if let Some(fault) = Script::next(&self.0.begin).flatten() {
                return Err(fault.port_error());
            }
        }
        Ok(Box::new(ScriptedConnection(Arc::clone(&self.0))))
    }
}

impl ConnectionSource for ScriptedSource {
    fn acquire(&self, policy: ReadPolicy, transaction: Option<TxnMode>) -> AcquisitionFuture<'_> {
        Box::pin(acquire_routed(
            policy,
            Duration::MAX,
            move |step| async move {
                self.acquired(step.route, transaction)
                    .map_err(|error| RouteFailure {
                        error,
                        release: None,
                        lost_unused: false,
                    })
            },
        ))
    }
}

/// A wait in progress, which notes being dropped before it completes.
struct Waited {
    script: Arc<Script>,
    armed: bool,
}

impl Waited {
    fn completed(mut self) {
        self.script.note("waited");
        self.armed = false;
    }
}

impl Drop for Waited {
    fn drop(&mut self) {
        if self.armed {
            self.script.note("wait dropped");
        }
    }
}

/// Completes at its second poll, so that a caller not awaiting it finishes
/// first.
async fn yielded() {
    let mut polled = false;
    std::future::poll_fn(|context| {
        if polled {
            Poll::Ready(())
        } else {
            polled = true;
            context.waker().wake_by_ref();
            Poll::Pending
        }
    })
    .await;
}

struct ScriptedConnection(Arc<Script>);

impl PortConnection for ScriptedConnection {
    fn execute_rows<'a>(&'a self, _: &'a Statement) -> PortFuture<'a, Box<dyn ResultSet>> {
        self.0.note("read");
        let fault = Script::next(&self.0.rows).unwrap_or(Fault::Sqlstate("XX000"));
        Box::pin(async move {
            yielded().await;
            Err(fault.port_error())
        })
    }

    fn execute_count<'a>(&'a self, _: &'a Statement) -> PortFuture<'a, u64> {
        unreachable!("these attempts write nothing")
    }

    fn release(self: Box<Self>) -> PendingRelease {
        unreachable!("an attempt ends by finishing its transaction")
    }

    fn finish(self: Box<Self>, end: TransactionEnd) -> PortFuture<'static, PendingRelease> {
        let script = Arc::clone(&self.0);
        script.note(format!("{end:?}"));
        let finished = Script::next(&script.finish).flatten();
        Box::pin(async move {
            yielded().await;
            script.note("released");
            finished.map_or(
                Ok(PendingRelease::settled(ReleaseOutcome::Returned)),
                |fault| Err(fault.port_error()),
            )
        })
    }
}

/// Polls `future` until it completes, waking itself, as nothing it awaits
/// here waits on anything outside it.
fn run<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let mut context = Context::from_waker(Waker::noop());
    for _ in 0..1000 {
        if let Poll::Ready(output) = future.as_mut().poll(&mut context) {
            return output;
        }
    }
    unreachable!("a scripted transaction completes within a thousand polls")
}

const WALLET: EntityIdentity = EntityIdentity::new(None, "Wallet");

fn runtime(script: &Arc<Script>) -> Runtime<()> {
    let model = form_model(vec![
        EntityDeclaration::new(WALLET)
            .table(Some("wallet"))
            .attributes([AttributeDeclaration::new("id", NeutralType::Int64, None)
                .primary_key(Some(PrimaryKeyGeneration::ApplicationAssigned))]),
    ])
    .unwrap();
    let binding = Binding::new(
        &Dialect::POSTGRES,
        "schema",
        Some(Location::new(vec!["px".to_owned()])),
        [],
        [],
        [],
    );
    let selection = ModelSelection::prepare(model, &binding, "scripted", ()).unwrap();
    run(Runtime::open(
        &Scripted(Arc::clone(script)),
        Arc::new(ServingModel::new(selection)),
        1,
        Box::new(parallax_core::Timestamp::now),
    ))
    .unwrap()
}

fn retrying(max_retries: u32) -> TxnOptions {
    TxnOptions::default().with_retry_policy(RetryPolicy::new(max_retries))
}

/// Runs a transaction whose closure returns `Ok` under the root's default
/// policy, answering how many times it ran and what the transaction returned.
fn committing(
    runtime: &Runtime<()>,
    access: AccessMode,
    options: &TxnOptions,
) -> (usize, Result<(), Error>) {
    let policy = runtime.declared_routes().default_read_policy();
    committing_under(policy, runtime, access, options)
}

/// As [`committing`], under `policy`.
fn committing_under(
    policy: ReadPolicy,
    runtime: &Runtime<()>,
    access: AccessMode,
    options: &TxnOptions,
) -> (usize, Result<(), Error>) {
    let runs = AtomicUsize::new(0);
    let outcome = run(runtime.run_txn(
        &runtime.database_login_authority(),
        access,
        policy,
        options,
        |attempt: TxnAttempt<()>| {
            runs.fetch_add(1, Ordering::SeqCst);
            async move { (attempt, Ok::<_, Error>(())) }
        },
    ));
    (runs.into_inner(), outcome)
}

/// The edition `error` reports, which a scripted root serves as `scripted`.
fn edition(error: &Error) -> Option<&str> {
    error.edition().map(Edition::as_str)
}

/// The route of the failed acquisition that caused `error`.
fn failed_on(error: &Error) -> Option<Route> {
    std::error::Error::source(error)?
        .downcast_ref::<FailedAcquisition>()
        .map(|failed| failed.selection.route)
}

fn deadlock_category(error: &Error) -> bool {
    error
        .as_database_error()
        .is_some_and(|database| database.category() == Some(Category::Deadlock))
}

#[test]
fn operations_on_one_selection_share_the_statements_the_root_renders_for_it() {
    let runtime = runtime(&Arc::new(Script::default()));
    let (first, second) = (runtime.adopt(), runtime.adopt());
    assert!(Arc::ptr_eq(&first, &second));
    assert_eq!(*first.edition(), "scripted");
    assert_eq!(first.selection().edition(), first.edition());
    assert!(format!("{first:?}").contains(r#"AdoptedSelection { edition: Edition("scripted")"#));
    assert!(format!("{runtime:?}").contains(r#"serving: Edition("scripted")"#));
}

#[test]
fn capturing_the_login_s_authority_acquires_nothing() {
    let script = Arc::new(Script::default());
    let authority = runtime(&script).database_login_authority();
    assert_eq!(authority.actor().to_string(), "db-login:scripted");
    assert_eq!(script.log(), [""; 0]);
}

#[test]
fn disabling_deadlock_replay_returns_the_commit_failure_without_a_wait() {
    let options =
        TxnOptions::default().with_retry_policy(RetryPolicy::new(3).with_retry_deadlocks(false));
    for code in ["40P01", "40001"] {
        let script = Arc::new(Script::default());
        script
            .finish
            .lock()
            .unwrap()
            .push_back(Some(Fault::Sqlstate(code)));
        let (runs, outcome) = committing(&runtime(&script), AccessMode::ReadWrite, &options);
        let error = outcome.unwrap_err();
        assert_eq!(error.as_database_error().unwrap().native_code(), Some(code));
        assert!(error.is_transient());
        assert!(!error.to_string().contains("bounded retry exhausted"));
        assert_eq!(runs, 1);
        assert_eq!(script.log(), ["acquire", "begin", "Commit", "released"]);
    }
}

#[test]
fn a_commit_serialization_failure_runs_again_only_once_the_connection_is_released() {
    let script = Arc::new(Script::default());
    script
        .finish
        .lock()
        .unwrap()
        .push_back(Some(Fault::Sqlstate("40001")));
    let runtime = runtime(&script);
    let (runs, outcome) = committing(&runtime, AccessMode::ReadWrite, &retrying(3));
    outcome.unwrap();
    assert_eq!(runs, 2);
    assert_eq!(
        script.log(),
        [
            "acquire", "begin", "Commit", "released", "wait", "waited", "acquire", "begin",
            "Commit", "released",
        ]
    );
}

#[test]
fn a_spent_bound_returns_the_last_commit_failure_after_as_many_waits_as_reruns() {
    let script = Arc::new(Script::default());
    script.finish.lock().unwrap().extend([
        Some(Fault::Sqlstate("40P01")),
        Some(Fault::Sqlstate("40P01")),
    ]);
    let runtime = runtime(&script);
    let (runs, outcome) = committing(&runtime, AccessMode::ReadOnly, &retrying(1));
    let failure = outcome.unwrap_err();
    assert!(deadlock_category(&failure));
    assert!(
        failure
            .to_string()
            .contains("after 2 attempts (max_retries=1)")
    );
    assert_eq!(runs, 2);
    assert_eq!(
        script.log().iter().filter(|event| *event == "wait").count(),
        1
    );
}

#[test]
fn a_failed_acquisition_or_begin_ends_the_invocation_without_running_the_closure() {
    let starved = Arc::new(Script::default());
    starved.acquire.lock().unwrap().push_back(Fault::Starved);
    let (runs, outcome) = committing(&runtime(&starved), AccessMode::ReadWrite, &retrying(3));
    let failure = outcome.unwrap_err();
    assert_eq!(
        (failure.kind(), edition(&failure)),
        (ErrorKind::Unavailable, Some("scripted"))
    );
    assert_eq!(failed_on(&failure), Some(Route::Writer));
    assert_eq!((runs, starved.log()), (0, vec!["acquire".to_owned()]));

    let refused = Arc::new(Script::default());
    refused
        .begin
        .lock()
        .unwrap()
        .push_back(Some(Fault::Sqlstate("40001")));
    let (runs, outcome) = committing(&runtime(&refused), AccessMode::ReadWrite, &retrying(3));
    let failure = outcome.unwrap_err();
    assert!(deadlock_category(&failure));
    assert_eq!(failed_on(&failure), Some(Route::Writer));
    assert_eq!(edition(&failure), Some("scripted"));
    assert_eq!(
        (runs, refused.log()),
        (0, vec!["acquire".to_owned(), "begin".to_owned()])
    );
}

#[test]
fn every_attempt_of_a_transaction_acquires_from_the_route_its_access_mode_requests() {
    for (access, acquired) in [
        (AccessMode::ReadOnly, "acquire from the reader"),
        (AccessMode::ReadWrite, "acquire"),
    ] {
        let script = Arc::new(reading_at(&[IsolationLevel::ReadCommitted]));
        script
            .finish
            .lock()
            .unwrap()
            .push_back(Some(Fault::Sqlstate("40001")));
        let (runs, outcome) = committing(&runtime(&script), access, &retrying(3));
        outcome.unwrap();
        assert_eq!(runs, 2);
        assert_eq!(acquisitions(&script), [acquired; 2], "{access:?}");
    }
}

/// The acquisitions `script` saw, in order.
fn acquisitions(script: &Script) -> Vec<String> {
    let mut log = script.log();
    log.retain(|event| event.starts_with("acquire"));
    log
}

#[test]
fn a_transaction_that_moved_to_the_writer_retries_there() {
    let script = Arc::new(reading_at(&[IsolationLevel::ReadCommitted]));
    script.acquire.lock().unwrap().push_back(Fault::Unreached);
    script.finish.lock().unwrap().extend([
        Some(Fault::Sqlstate("40001")),
        Some(Fault::Sqlstate("40001")),
    ]);
    let runtime = runtime(&script);
    let preferred = ReadPolicy::ReaderPreferred;
    let (runs, outcome) = committing_under(preferred, &runtime, AccessMode::ReadOnly, &retrying(3));
    outcome.unwrap();
    assert_eq!(runs, 3);
    assert_eq!(
        acquisitions(&script),
        ["acquire from the reader", "acquire", "acquire", "acquire"]
    );
    let (_, next) = committing_under(preferred, &runtime, AccessMode::ReadOnly, &retrying(3));
    next.unwrap();
    assert_eq!(
        acquisitions(&script).last().unwrap(),
        "acquire from the reader",
        "another transaction asks the reader again"
    );
}

#[test]
fn a_read_that_moved_to_a_writer_that_failed_it_asks_no_reader_again() {
    let script = Arc::new(reading_at(&[IsolationLevel::ReadCommitted]));
    script
        .acquire
        .lock()
        .unwrap()
        .extend([Fault::Unreached, Fault::Starved, Fault::Starved]);
    let runtime = Arc::new(runtime(&script));
    let plan = ReadPlan::new(
        runtime.adopt().model().entity(&WALLET).unwrap(),
        ObjectQuery::filtered(Predicate::Constant(true)),
    )
    .unwrap();
    let authority = runtime.database_login_authority();
    let read = StandaloneRead::begin(&runtime, &authority, ReadPolicy::ReaderPreferred);
    for _ in 0..2 {
        let failure = run(read.read(&plan)).map(drop).unwrap_err();
        assert_eq!(failed_on(&failure), Some(Route::Writer));
    }
    assert_eq!(
        acquisitions(&script),
        ["acquire from the reader", "acquire", "acquire"]
    );
}

#[test]
fn a_level_a_preferred_reader_begins_nothing_at_runs_on_the_writer() {
    let script = Arc::new(reading_at(&[IsolationLevel::RepeatableRead]));
    let runtime = runtime(&script);
    for (isolation, acquired) in [
        (IsolationLevel::Serializable, "acquire"),
        (IsolationLevel::RepeatableRead, "acquire from the reader"),
    ] {
        let options = retrying(3).with_isolation(isolation);
        let (_, outcome) = committing_under(
            ReadPolicy::ReaderPreferred,
            &runtime,
            AccessMode::ReadOnly,
            &options,
        );
        outcome.unwrap();
        assert_eq!(acquisitions(&script).last().unwrap(), acquired);
    }
    assert_eq!(acquisitions(&script).len(), 2, "neither moved from a route");
}

#[test]
fn a_level_the_reader_begins_nothing_at_is_refused_before_anything_is_acquired() {
    let script = Arc::new(reading_at(&[IsolationLevel::RepeatableRead]));
    let runtime = runtime(&script);
    for isolation in [IsolationLevel::ReadCommitted, IsolationLevel::Serializable] {
        let options = retrying(3).with_isolation(isolation);
        let (runs, outcome) = committing(&runtime, AccessMode::ReadOnly, &options);
        let refused = outcome.unwrap_err();
        assert_eq!(
            (refused.kind(), refused.code(), edition(&refused), runs),
            (ErrorKind::Usage, "reader-isolation-unsupported", None, 0)
        );
        assert!(refused.to_string().contains("`ReadPolicy::WriterOnly`"));
    }
    assert_eq!(script.log(), [""; 0]);

    let options = retrying(3).with_isolation(IsolationLevel::Serializable);
    let (runs, outcome) = committing(&runtime, AccessMode::ReadWrite, &options);
    outcome.unwrap();
    assert_eq!(runs, 1);
}

#[test]
fn a_deadlock_whose_rollback_fails_ends_the_invocation() {
    let script = Arc::new(Script::default());
    script
        .rows
        .lock()
        .unwrap()
        .push_back(Fault::Sqlstate("40P01"));
    script
        .finish
        .lock()
        .unwrap()
        .push_back(Some(Fault::Sqlstate("08006")));
    let runtime = runtime(&script);
    let plan = ReadPlan::new(
        runtime.adopt().model().entity(&WALLET).unwrap(),
        ObjectQuery::filtered(Predicate::Constant(true)),
    )
    .unwrap();
    let runs = AtomicUsize::new(0);
    let (runtime, plan) = (&runtime, &plan);
    let outcome = run(runtime.run_txn(
        &runtime.database_login_authority(),
        AccessMode::ReadOnly,
        ReadPolicy::WriterOnly,
        &retrying(3),
        |attempt: TxnAttempt<()>| {
            runs.fetch_add(1, Ordering::SeqCst);
            async move {
                let read = attempt.read(runtime, plan).await.map(drop);
                (attempt, read)
            }
        },
    ));
    assert!(deadlock_category(&outcome.unwrap_err()));
    assert_eq!(runs.into_inner(), 1);
    assert_eq!(
        script.log(),
        ["acquire", "begin", "read", "Rollback", "released"]
    );
}

/// Polls `first` and then `second` at each poll until both complete.
async fn both<A: Future, B: Future>(first: A, second: B) -> (A::Output, B::Output) {
    let (mut first, mut second) = (pin!(first), pin!(second));
    let (mut first_output, mut second_output) = (None, None);
    std::future::poll_fn(|context| {
        if first_output.is_none() {
            first_output = match first.as_mut().poll(context) {
                Poll::Ready(output) => Some(output),
                Poll::Pending => None,
            };
        }
        if second_output.is_none() {
            second_output = match second.as_mut().poll(context) {
                Poll::Ready(output) => Some(output),
                Poll::Pending => None,
            };
        }
        match (first_output.take(), second_output.take()) {
            (Some(first), Some(second)) => Poll::Ready((first, second)),
            (first, second) => {
                (first_output, second_output) = (first, second);
                Poll::Pending
            }
        }
    })
    .await
}

#[test]
fn propagating_the_first_failure_preserves_replay_when_a_concurrent_read_also_failed() {
    let script = Arc::new(Script::default());
    script
        .rows
        .lock()
        .unwrap()
        .extend([Fault::Sqlstate("40001"), Fault::Sqlstate("25P02")]);
    let runtime = runtime(&script);
    let plan = ReadPlan::new(
        runtime.adopt().model().entity(&WALLET).unwrap(),
        ObjectQuery::filtered(Predicate::Constant(true)),
    )
    .unwrap();
    let runs = AtomicUsize::new(0);
    let (runtime, plan) = (&runtime, &plan);
    let outcome = run(runtime.run_txn(
        &runtime.database_login_authority(),
        AccessMode::ReadWrite,
        ReadPolicy::WriterOnly,
        &retrying(3),
        |attempt: TxnAttempt<()>| {
            runs.fetch_add(1, Ordering::SeqCst);
            async move {
                let (first, second) =
                    both(attempt.read(runtime, plan), attempt.read(runtime, plan)).await;
                let read = first.and(second).map(drop);
                (attempt, read)
            }
        },
    ));
    let failure = outcome.unwrap_err();
    assert_eq!(
        (failure.kind(), edition(&failure)),
        (ErrorKind::Database, Some("scripted"))
    );
    assert_eq!(
        runs.into_inner(),
        2,
        "the serialization failure reruns the closure although the read beside it then \
         failed for a reason that would not"
    );
}

/// A caller's error that propagates the Parallax failure it wraps.
#[derive(Debug)]
struct Wrapped(Error);

impl From<Error> for Wrapped {
    fn from(failure: Error) -> Self {
        Self(failure)
    }
}

impl TransactionError for Wrapped {
    fn parallax_error(&self) -> Option<&Error> {
        Some(&self.0)
    }
}

#[test]
fn a_failure_the_closure_wraps_replays_as_the_failure_that_doomed_its_attempt() {
    let script = Arc::new(Script::default());
    script
        .rows
        .lock()
        .unwrap()
        .push_back(Fault::Sqlstate("40001"));
    let runtime = runtime(&script);
    let plan = ReadPlan::new(
        runtime.adopt().model().entity(&WALLET).unwrap(),
        ObjectQuery::filtered(Predicate::Constant(true)),
    )
    .unwrap();
    let editions = Mutex::new(Vec::new());
    let (runtime, plan) = (&runtime, &plan);
    let outcome = run(runtime.run_txn(
        &runtime.database_login_authority(),
        AccessMode::ReadOnly,
        ReadPolicy::WriterOnly,
        &retrying(3),
        |attempt: TxnAttempt<()>| async {
            let read = attempt.read(runtime, plan).await.map(drop).map_err(Wrapped);
            if let Err(Wrapped(failure)) = &read {
                editions
                    .lock()
                    .unwrap()
                    .push(edition(failure).map(str::to_owned));
            }
            (attempt, read)
        },
    ));
    let Wrapped(last) = outcome.unwrap_err();
    assert_eq!(
        last.as_database_error().unwrap().native_code(),
        Some("XX000")
    );
    assert_eq!(
        editions.into_inner().unwrap(),
        [Some("scripted".to_owned()), Some("scripted".to_owned())],
        "the serialization failure, wrapped once the attempt reported it, runs the closure again"
    );
}

#[test]
fn dropping_a_transaction_while_it_waits_abandons_nothing_and_runs_nothing_again() {
    let script = Arc::new(Script {
        waits_forever: true,
        ..Script::default()
    });
    script
        .finish
        .lock()
        .unwrap()
        .push_back(Some(Fault::Sqlstate("40001")));
    let runtime = runtime(&script);
    let options = retrying(3);
    let runs = AtomicUsize::new(0);
    {
        let authority = runtime.database_login_authority();
        let mut transaction = pin!(runtime.run_txn(
            &authority,
            AccessMode::ReadWrite,
            ReadPolicy::WriterOnly,
            &options,
            |attempt| {
                runs.fetch_add(1, Ordering::SeqCst);
                async move { (attempt, Ok::<_, Error>(())) }
            }
        ));
        let mut context = Context::from_waker(Waker::noop());
        while !script.log().contains(&"wait".to_owned()) {
            assert!(transaction.as_mut().poll(&mut context).is_pending());
        }
        assert!(transaction.as_mut().poll(&mut context).is_pending());
    }
    assert_eq!(runs.into_inner(), 1);
    assert_eq!(
        script.log(),
        [
            "acquire",
            "begin",
            "Commit",
            "released",
            "wait",
            "wait dropped"
        ]
    );
}
