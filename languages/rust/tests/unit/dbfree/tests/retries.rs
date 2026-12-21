//! A transaction's attempts against a scripted port: the faults and the
//! order of cleanup and waiting that the shipped adapter cannot produce on
//! demand.

mod scripted_port;

use std::future::Future;
use std::pin::pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

use parallax_core::{
    AccessMode, AcquisitionError, AcquisitionReason, AttributeDeclaration, Binding, Category,
    DatabaseError, Dialect, Edition, EntityDeclaration, EntityIdentity, Error, ErrorKind,
    FailedAcquisition, IsolationLevel, Location, ModelSelection, NativeFailure, NeutralType,
    ObjectQuery, PortError, Predicate, PrimaryKeyGeneration, ReadPlan, ReadPolicy, RetryPolicy,
    Route, Runtime, ServingModel, StandaloneRead, TransactionEnd, TransactionError, TxnAttempt,
    TxnOptions, form_model,
};
use scripted_port::{Answer, PortCall, ScriptedPort};

/// A database failure with this SQLSTATE.
fn sqlstate(code: &str) -> Answer {
    Answer::Failure(PortError::Database(DatabaseError::classify(
        &Dialect::POSTGRES,
        NativeFailure {
            code: Some(code),
            message: "scripted",
            constraint: None,
            schema: None,
            table: None,
        },
    )))
}

/// No connection could be had in time.
fn starved() -> Answer {
    unacquired(AcquisitionReason::Timeout)
}

/// No server answered.
fn unreached() -> Answer {
    unacquired(AcquisitionReason::Unavailable)
}

fn unacquired(reason: AcquisitionReason) -> Answer {
    Answer::Failure(PortError::Acquisition(AcquisitionError::new(reason, None)))
}

/// The answers of an attempt that executes nothing and whose commit fails
/// with `code`.
fn failing_at_commit(code: &str) -> [Answer; 3] {
    [Answer::Proceed, Answer::Proceed, sqlstate(code)]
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

fn runtime(port: &ScriptedPort) -> Runtime<()> {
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
        port,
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
    let runtime = runtime(&ScriptedPort::answering([]));
    let (first, second) = (runtime.adopt(), runtime.adopt());
    assert!(Arc::ptr_eq(&first, &second));
    assert_eq!(*first.edition(), "scripted");
    assert_eq!(first.selection().edition(), first.edition());
    assert!(format!("{first:?}").contains(r#"AdoptedSelection { edition: Edition("scripted")"#));
    assert!(format!("{runtime:?}").contains(r#"serving: Edition("scripted")"#));
}

#[test]
fn capturing_the_login_s_authority_acquires_nothing() {
    let port = ScriptedPort::answering([]);
    let authority = runtime(&port).database_login_authority();
    assert_eq!(authority.actor().to_string(), "db-login:scripted");
    assert_eq!(port.calls(), []);
}

#[test]
fn disabling_deadlock_replay_returns_the_commit_failure_without_a_wait() {
    let options =
        TxnOptions::default().with_retry_policy(RetryPolicy::new(3).with_retry_deadlocks(false));
    for code in ["40P01", "40001"] {
        let port = ScriptedPort::answering(failing_at_commit(code));
        let (runs, outcome) = committing(&runtime(&port), AccessMode::ReadWrite, &options);
        let error = outcome.unwrap_err();
        assert_eq!(error.as_database_error().unwrap().native_code(), Some(code));
        assert!(error.is_transient());
        assert!(!error.to_string().contains("bounded retry exhausted"));
        assert_eq!(runs, 1);
        assert_eq!(
            port.calls(),
            [
                PortCall::Acquire(Route::Writer),
                PortCall::Begin,
                PortCall::Finish(TransactionEnd::Commit),
                PortCall::Release,
            ]
        );
    }
}

#[test]
fn a_commit_serialization_failure_runs_again_only_once_the_connection_is_released() {
    let port = ScriptedPort::answering(failing_at_commit("40001"));
    let runtime = runtime(&port);
    let (runs, outcome) = committing(&runtime, AccessMode::ReadWrite, &retrying(3));
    outcome.unwrap();
    assert_eq!(runs, 2);
    assert_eq!(
        port.calls(),
        [
            PortCall::Acquire(Route::Writer),
            PortCall::Begin,
            PortCall::Finish(TransactionEnd::Commit),
            PortCall::Release,
            PortCall::Wait,
            PortCall::WaitCompleted,
            PortCall::Acquire(Route::Writer),
            PortCall::Begin,
            PortCall::Finish(TransactionEnd::Commit),
            PortCall::Release,
        ]
    );
}

#[test]
fn a_spent_bound_returns_the_last_commit_failure_after_as_many_waits_as_reruns() {
    let port = ScriptedPort::answering(
        [failing_at_commit("40P01"), failing_at_commit("40P01")]
            .into_iter()
            .flatten(),
    );
    let runtime = runtime(&port);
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
        port.calls()
            .iter()
            .filter(|call| **call == PortCall::Wait)
            .count(),
        1
    );
}

#[test]
fn a_failed_acquisition_or_begin_ends_the_invocation_without_running_the_closure() {
    let port = ScriptedPort::answering([starved()]);
    let (runs, outcome) = committing(&runtime(&port), AccessMode::ReadWrite, &retrying(3));
    let failure = outcome.unwrap_err();
    assert_eq!(
        (failure.kind(), edition(&failure)),
        (ErrorKind::Unavailable, Some("scripted"))
    );
    assert_eq!(failed_on(&failure), Some(Route::Writer));
    assert_eq!(
        (runs, port.calls()),
        (0, vec![PortCall::Acquire(Route::Writer)])
    );

    let port = ScriptedPort::answering([Answer::Proceed, sqlstate("40001")]);
    let (runs, outcome) = committing(&runtime(&port), AccessMode::ReadWrite, &retrying(3));
    let failure = outcome.unwrap_err();
    assert!(deadlock_category(&failure));
    assert_eq!(failed_on(&failure), Some(Route::Writer));
    assert_eq!(edition(&failure), Some("scripted"));
    assert_eq!(
        (runs, port.calls()),
        (0, vec![PortCall::Acquire(Route::Writer), PortCall::Begin])
    );
}

#[test]
fn every_attempt_of_a_transaction_acquires_from_the_route_its_access_mode_requests() {
    for (access, acquired) in [
        (AccessMode::ReadOnly, Route::Reader),
        (AccessMode::ReadWrite, Route::Writer),
    ] {
        let port = ScriptedPort::answering(failing_at_commit("40001"))
            .with_reader_at(&[IsolationLevel::ReadCommitted]);
        let (runs, outcome) = committing(&runtime(&port), access, &retrying(3));
        outcome.unwrap();
        assert_eq!(runs, 2);
        assert_eq!(acquisitions(&port), [acquired; 2], "{access:?}");
    }
}

/// The routes `port` was asked for a connection of, in order.
fn acquisitions(port: &ScriptedPort) -> Vec<Route> {
    port.calls()
        .into_iter()
        .filter_map(|call| match call {
            PortCall::Acquire(route) => Some(route),
            _ => None,
        })
        .collect()
}

#[test]
fn a_transaction_that_moved_to_the_writer_retries_there() {
    let port = ScriptedPort::answering(
        [unreached()]
            .into_iter()
            .chain(failing_at_commit("40001"))
            .chain(failing_at_commit("40001")),
    )
    .with_reader_at(&[IsolationLevel::ReadCommitted]);
    let runtime = runtime(&port);
    let preferred = ReadPolicy::ReaderPreferred;
    let (runs, outcome) = committing_under(preferred, &runtime, AccessMode::ReadOnly, &retrying(3));
    outcome.unwrap();
    assert_eq!(runs, 3);
    assert_eq!(
        acquisitions(&port),
        [Route::Reader, Route::Writer, Route::Writer, Route::Writer]
    );
    let (_, next) = committing_under(preferred, &runtime, AccessMode::ReadOnly, &retrying(3));
    next.unwrap();
    assert_eq!(
        acquisitions(&port).last(),
        Some(&Route::Reader),
        "another transaction asks the reader again"
    );
}

#[test]
fn a_read_that_moved_to_a_writer_that_failed_it_asks_no_reader_again() {
    let port = ScriptedPort::answering([unreached(), starved(), starved()])
        .with_reader_at(&[IsolationLevel::ReadCommitted]);
    let runtime = Arc::new(runtime(&port));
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
        acquisitions(&port),
        [Route::Reader, Route::Writer, Route::Writer]
    );
}

#[test]
fn a_level_a_preferred_reader_begins_nothing_at_runs_on_the_writer() {
    let port = ScriptedPort::answering([]).with_reader_at(&[IsolationLevel::RepeatableRead]);
    let runtime = runtime(&port);
    for (isolation, acquired) in [
        (IsolationLevel::Serializable, Route::Writer),
        (IsolationLevel::RepeatableRead, Route::Reader),
    ] {
        let options = retrying(3).with_isolation(isolation);
        let (_, outcome) = committing_under(
            ReadPolicy::ReaderPreferred,
            &runtime,
            AccessMode::ReadOnly,
            &options,
        );
        outcome.unwrap();
        assert_eq!(acquisitions(&port).last(), Some(&acquired));
    }
    assert_eq!(acquisitions(&port).len(), 2, "neither moved from a route");
}

#[test]
fn a_level_the_reader_begins_nothing_at_is_refused_before_anything_is_acquired() {
    let port = ScriptedPort::answering([]).with_reader_at(&[IsolationLevel::RepeatableRead]);
    let runtime = runtime(&port);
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
    assert_eq!(port.calls(), []);

    let options = retrying(3).with_isolation(IsolationLevel::Serializable);
    let (runs, outcome) = committing(&runtime, AccessMode::ReadWrite, &options);
    outcome.unwrap();
    assert_eq!(runs, 1);
}

#[test]
fn a_deadlock_whose_rollback_fails_ends_the_invocation() {
    let port = ScriptedPort::answering([
        Answer::Proceed,
        Answer::Proceed,
        sqlstate("40P01"),
        sqlstate("08006"),
    ]);
    let runtime = runtime(&port);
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
    let calls = port.calls();
    assert!(
        matches!(
            calls[..],
            [
                PortCall::Acquire(Route::Writer),
                PortCall::Begin,
                PortCall::Rows(_),
                PortCall::Finish(TransactionEnd::Rollback),
                PortCall::Release,
            ]
        ),
        "{calls:?}"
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
    let port = ScriptedPort::answering([
        Answer::Proceed,
        Answer::Proceed,
        sqlstate("40001"),
        sqlstate("25P02"),
        Answer::Proceed,
        Answer::Proceed,
        Answer::Proceed,
        sqlstate("XX000"),
        sqlstate("XX000"),
    ]);
    let runtime = runtime(&port);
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
    let port = ScriptedPort::answering([
        Answer::Proceed,
        Answer::Proceed,
        sqlstate("40001"),
        Answer::Proceed,
        Answer::Proceed,
        Answer::Proceed,
        sqlstate("XX000"),
    ]);
    let runtime = runtime(&port);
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
    let port = ScriptedPort::answering(failing_at_commit("40001")).waiting_forever();
    let runtime = runtime(&port);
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
        while !port.calls().contains(&PortCall::Wait) {
            assert!(transaction.as_mut().poll(&mut context).is_pending());
        }
        assert!(transaction.as_mut().poll(&mut context).is_pending());
    }
    assert_eq!(runs.into_inner(), 1);
    assert_eq!(
        port.calls(),
        [
            PortCall::Acquire(Route::Writer),
            PortCall::Begin,
            PortCall::Finish(TransactionEnd::Commit),
            PortCall::Release,
            PortCall::Wait,
            PortCall::WaitDropped,
        ]
    );
}
