//! What an operation allocates, from its start to its end over a scripted
//! port. The counts are exact, so an allocation made for an observer that is
//! not there would raise them. They hold what the caller and the port's contract
//! allocate too, so a change to either, or to the engine, that adds or removes an
//! allocation on purpose updates them. What observing adds is counted apart.

mod observed_reads;
mod scripted_port;

use std::iter;
use std::sync::{Arc, Mutex};

use allocation_counter::{AllocationInfo, measure};
use observed_reads::{drained, page_of};
use parallax_core::{
    AccessMode, Assignments, AuthoredPayload, Binding, BoxError, Concurrency, Dialect, Error,
    ExecutionAuthority, ExecutionEvent, LifecycleHandler, LifecycleProvider, Location,
    ModelSelection, ObjectQuery, OrderedWriteResult, Predicate, ReadPlan, ReadPolicy, ReadPurpose,
    RetryPolicy, RootExecution, Route, Runtime, ServingModel, StandaloneRead, StatedKey,
    StatedRevision, StatementOutcome, TransactionEnd, TxnAttempt, TxnOptions, Value, Version,
    WireInputs, WriteEvidence, WriteIntent,
};
use parallax_telemetry::Telemetry;
use scripted_port::{
    ACCOUNT, Answer, PortCall, ScriptedPort, ScriptedRows, TICKET, WALLET, model, run, sqlstate,
};

const UNOBSERVED_READ_ALLOCATIONS: u64 = 28;
const UNOBSERVED_STREAM_ALLOCATIONS: u64 = 109;
const UNOBSERVED_TRANSACTION_ALLOCATIONS: u64 = 30;
const UNOBSERVED_TRANSACTION_STREAM_ALLOCATIONS: u64 = 107;
const UNOBSERVED_FLUSH_ALLOCATIONS: u64 = 191;
const UNOBSERVED_RETRIED_ALLOCATIONS: u64 = 506;

/// What observing a read or a stream allocates for a handler that allocates
/// nothing: its root, that root's handlers and its open activities. It locks one mutex too.
const OBSERVING_ALLOCATIONS: u64 = 3;

/// What `Telemetry` allocates for a root it only logs, or only measures, beside
/// what observing one takes: its handler, and the entries of the activities that
/// are open.
const TELEMETRY_ALLOCATIONS: u64 = 2;

/// The mutexes a writable attempt makes and locks: over its unit of work, and
/// over what doomed it.
const ATTEMPT_MUTEXES: u64 = 2;

/// What a mutex allocates when first locked: once where the platform's is a
/// pthread mutex, as on macOS, and never where it is a futex, as on Linux.
fn mutex_allocations() -> u64 {
    measure(|| drop(Mutex::new(()).lock())).count_total
}

/// The calls the first run of `operation` makes of `port`, and how many times
/// its second allocates, once the first has rendered its statements and set up
/// what the root and the thread keep.
fn allocations(port: &ScriptedPort, operation: impl Fn()) -> (Vec<PortCall>, u64) {
    operation();
    let calls = port.calls();
    port.stop_recording();
    (calls, measure(operation).count_total)
}

fn runtime(port: &ScriptedPort) -> Arc<Runtime<()>> {
    observed_runtime(port, Vec::new())
}

fn observed_runtime(
    port: &ScriptedPort,
    providers: Vec<Box<dyn LifecycleProvider>>,
) -> Arc<Runtime<()>> {
    let binding = Binding::new(
        &Dialect::POSTGRES,
        "schema",
        Some(Location::new(vec!["px".to_owned()])),
        [],
        [],
        [],
    );
    let selection =
        ModelSelection::prepare(model(&["owner", "note"]), &binding, "scripted", ()).unwrap();
    let opening = Runtime::open(
        port,
        Arc::new(ServingModel::new(selection)),
        8,
        Box::new(parallax_core::Timestamp::now),
        providers,
    );
    Arc::new(run(opening).unwrap())
}

/// The plan reading every wallet.
fn every_wallet(runtime: &Runtime<()>) -> ReadPlan {
    let every = ObjectQuery::filtered(Predicate::Constant(true));
    ReadPlan::new(runtime.adopt().model().entity(&WALLET).unwrap(), every).unwrap()
}

/// The answer to a read of every wallet, of which there are two.
fn two_wallets() -> Answer {
    let rows = [1, 2].map(|id| vec![Value::Int64(id)]).to_vec();
    Answer::Pipeline(vec![ScriptedRows::Held(rows)])
}

/// A script answering an operation's statements with `answers` at each of the
/// two runs [`allocations`] makes.
fn twice<const N: usize>(answers: impl Fn() -> [Answer; N]) -> ScriptedPort {
    ScriptedPort::answering([answers(), answers()].into_iter().flatten())
}

/// Runs a writable transaction of `body` on `runtime`, which commits.
fn transact(
    runtime: &Runtime<()>,
    authority: &ExecutionAuthority,
    body: &impl AsyncFn(&TxnAttempt<()>),
) {
    let options = TxnOptions::default().with_concurrency_preference(Concurrency::Optimistic);
    transact_with(&options, runtime, authority, body);
}

/// As [`transact`], with these `options`.
fn transact_with(
    options: &TxnOptions,
    runtime: &Runtime<()>,
    authority: &ExecutionAuthority,
    body: &impl AsyncFn(&TxnAttempt<()>),
) {
    run(runtime.run_txn(
        authority,
        AccessMode::ReadWrite,
        ReadPolicy::WriterOnly,
        options,
        |attempt: TxnAttempt<()>| async move {
            body(&attempt).await;
            (attempt, Ok::<_, Error>(()))
        },
    ))
    .unwrap();
}

async fn insert_wallet(attempt: &TxnAttempt<()>, runtime: &Runtime<()>, id: i64) {
    let adopted = attempt.adopted_selection();
    let wallets = adopted.model().entity(&WALLET).unwrap();
    let row = WireInputs::default().set("id", Value::Int64(id));
    let opening = attempt
        .open(wallets, (None, None), || AuthoredPayload::Wire(row))
        .unwrap();
    attempt.insert(runtime, wallets, opening).await.unwrap();
}

/// Reads `plan` in `attempt`.
async fn read_wallets(attempt: &TxnAttempt<()>, runtime: &Runtime<()>, plan: &ReadPlan) {
    attempt
        .read(runtime, plan, ReadPurpose::Wire, |fetched, _| Ok(fetched))
        .await
        .map(drop)
        .unwrap();
}

/// Assigns `field` of account `id`, stated at version 1.
async fn amend(attempt: &TxnAttempt<()>, runtime: &Runtime<()>, id: i64, field: &'static str) {
    let evidence = WriteEvidence::Stated {
        entity: attempt
            .adopted_selection()
            .model()
            .entity(&ACCOUNT)
            .unwrap(),
        key: StatedKey::Wire(Value::Int64(id)),
        revision: StatedRevision::Version(Version::of(&Value::Int64(1)).unwrap()),
    };
    let assigned = WireInputs::default().set(field, Value::String("x".to_owned()));
    let intent = WriteIntent::Amend(Box::new(move |entity| {
        Assignments::judged(entity, AuthoredPayload::Wire(assigned))
    }));
    attempt
        .write(runtime, evidence, (None, None), intent)
        .await
        .unwrap();
}

#[test]
fn an_unobserved_standalone_read_allocates_its_baseline() {
    let port = twice(|| [two_wallets()]);
    let runtime = runtime(&port);
    let authority = runtime.database_login_authority();
    let plan = every_wallet(&runtime);
    let (calls, allocated) = allocations(&port, || {
        let read = StandaloneRead::begin(&runtime, &authority, ReadPolicy::WriterOnly);
        run(read
            .unwrap()
            .read(&plan, ReadPurpose::Wire, |fetched, _| Ok(fetched)))
        .map(drop)
        .unwrap();
    });
    assert!(
        matches!(
            calls[..],
            [
                PortCall::Acquire(Route::Writer),
                PortCall::Pipeline(_),
                PortCall::Release
            ]
        ),
        "{calls:?}"
    );
    assert_eq!(allocated, UNOBSERVED_READ_ALLOCATIONS);
}

#[test]
fn an_unobserved_transaction_without_a_flush_allocates_its_baseline() {
    let port = twice(|| [two_wallets()]);
    let runtime = runtime(&port);
    let authority = runtime.database_login_authority();
    let plan = every_wallet(&runtime);
    let (calls, allocated) = allocations(&port, || {
        transact(&runtime, &authority, &async |attempt| {
            read_wallets(attempt, &runtime, &plan).await;
        });
    });
    assert!(
        matches!(
            calls[..],
            [
                PortCall::Acquire(Route::Writer),
                PortCall::Begin,
                PortCall::Pipeline(_),
                PortCall::Finish(TransactionEnd::Commit),
                PortCall::Release,
            ]
        ),
        "{calls:?}"
    );
    assert_eq!(
        allocated,
        UNOBSERVED_TRANSACTION_ALLOCATIONS + ATTEMPT_MUTEXES * mutex_allocations()
    );
}

#[test]
fn an_unobserved_transaction_flushing_for_a_read_and_its_commit_allocates_its_baseline() {
    let port = twice(|| {
        let both_amended = [StatementOutcome::Affected(1), StatementOutcome::Affected(1)];
        [
            Answer::Count(1),
            two_wallets(),
            Answer::OrderedWrites(OrderedWriteResult::Complete(both_amended.to_vec())),
        ]
    });
    let runtime = runtime(&port);
    let authority = runtime.database_login_authority();
    let plan = every_wallet(&runtime);
    let (calls, allocated) = allocations(&port, || {
        transact(&runtime, &authority, &async |attempt| {
            insert_wallet(attempt, &runtime, 9).await;
            read_wallets(attempt, &runtime, &plan).await;
            amend(attempt, &runtime, 1, "owner").await;
            amend(attempt, &runtime, 2, "note").await;
        });
    });
    assert!(
        matches!(
            calls[..],
            [
                PortCall::Acquire(Route::Writer),
                PortCall::Begin,
                PortCall::Count(_),
                PortCall::Pipeline(_),
                PortCall::OrderedWrites(_),
                PortCall::Finish(TransactionEnd::Commit),
                PortCall::Release,
            ]
        ),
        "{calls:?}"
    );
    assert_eq!(
        allocated,
        UNOBSERVED_FLUSH_ALLOCATIONS + ATTEMPT_MUTEXES * mutex_allocations()
    );
}

/// The answers to an attempt that locks two accounts to amend them alike and
/// reserves a key, and whose commit ends as `committed`.
fn locking_answers(committed: Answer) -> [Answer; 8] {
    let account = |id| {
        let row = vec![Value::Int64(id), Value::Null, Value::Null, Value::Int64(1)];
        Answer::Pipeline(vec![ScriptedRows::Held(vec![row])])
    };
    let reserved = vec![
        Value::Int64(1),
        Value::Int64(1),
        Value::Int64(1),
        Value::Int64(i64::MAX),
        Value::Boolean(false),
        Value::String("bigint".to_owned()),
    ];
    let ordinals = [1, 2].map(|ordinal| vec![Value::Int64(ordinal)]).to_vec();
    [
        Answer::Proceed,
        Answer::Proceed,
        account(1),
        account(2),
        Answer::Proceed,
        Answer::Rows(ScriptedRows::Held(vec![reserved])),
        Answer::Rows(ScriptedRows::Held(ordinals)),
        committed,
    ]
}

#[test]
fn an_unobserved_transaction_locking_reserving_and_running_again_allocates_its_baseline() {
    let script = [true, false, true, false].map(|fails| {
        locking_answers(if fails {
            sqlstate("40001")
        } else {
            Answer::Proceed
        })
    });
    let port = ScriptedPort::answering(script.into_iter().flatten());
    let runtime = runtime(&port);
    let authority = runtime.database_login_authority();
    let options = TxnOptions::default().with_concurrency_preference(Concurrency::Locking);
    let (calls, allocated) = allocations(&port, || {
        transact_with(&options, &runtime, &authority, &async |attempt| {
            amend(attempt, &runtime, 1, "owner").await;
            amend(attempt, &runtime, 2, "owner").await;
            let model = attempt.adopted_selection().model();
            let key = model.entity(&TICKET).unwrap().sequenced_key().unwrap();
            attempt.next_key(&runtime, key).await.unwrap();
        });
    });
    let counted = |wanted: fn(&PortCall) -> bool| calls.iter().filter(|call| wanted(call)).count();
    assert_eq!(counted(|call| matches!(call, PortCall::Begin)), 2);
    assert_eq!(counted(|call| matches!(call, PortCall::Pipeline(_))), 4);
    assert_eq!(counted(|call| matches!(call, PortCall::Rows(_))), 4);
    assert_eq!(
        allocated,
        UNOBSERVED_RETRIED_ALLOCATIONS + 2 * ATTEMPT_MUTEXES * mutex_allocations()
    );
}

/// A provider that accepts each root where it is `true`, with a handler that
/// allocates nothing.
struct Accepting(bool);

impl LifecycleProvider for Accepting {
    fn open(&self, _: &RootExecution) -> Result<Option<Box<dyn LifecycleHandler>>, BoxError> {
        let handler = |_: &ExecutionEvent<'_>| Ok(());
        Ok(self
            .0
            .then(|| Box::new(handler) as Box<dyn LifecycleHandler>))
    }
}

/// What the second and the third read of `rows` wallets allocate, where
/// `providers` observe them.
fn read_twice(rows: i64, providers: Vec<Box<dyn LifecycleProvider>>) -> [AllocationInfo; 2] {
    let held = (0..rows)
        .map(|id| vec![Value::Int64(id)])
        .collect::<Vec<_>>();
    let answers = iter::repeat_with(|| Answer::Pipeline(vec![ScriptedRows::Held(held.clone())]));
    let port = ScriptedPort::answering(answers.take(3));
    let runtime = observed_runtime(&port, providers);
    let authority = runtime.database_login_authority();
    let plan = every_wallet(&runtime);
    let read = || {
        let read = StandaloneRead::begin(&runtime, &authority, ReadPolicy::WriterOnly).unwrap();
        run(read.read(&plan, ReadPurpose::Wire, |fetched, _| Ok(fetched)))
            .map(drop)
            .unwrap();
    };
    port.stop_recording();
    read();
    [measure(read), measure(read)]
}

#[test]
fn a_read_every_provider_declines_allocates_as_one_nobody_observes() {
    let declining = || Box::new(Accepting(false)) as Box<dyn LifecycleProvider>;
    for allocated in read_twice(2, vec![declining(), declining()]) {
        assert_eq!(allocated.count_total, UNOBSERVED_READ_ALLOCATIONS);
    }
}

#[test]
fn observing_a_read_allocates_the_same_whatever_it_returns_and_keeps_nothing() {
    for rows in [0, 2, 2_000] {
        let unobserved = read_twice(rows, Vec::new());
        let observed = read_twice(rows, vec![Box::new(Accepting(true))]);
        for (observed, unobserved) in observed.iter().zip(&unobserved) {
            assert_eq!(
                observed.count_total - unobserved.count_total,
                OBSERVING_ALLOCATIONS + mutex_allocations(),
                "{rows} rows"
            );
            assert_eq!(observed.count_current, unobserved.count_current);
            assert_eq!(observed.bytes_current, unobserved.bytes_current);
        }
    }
}

/// What the second and the third of these transactions allocate, where
/// `providers` observe them: one that commits at its attempt numbered
/// `attempts`, each of which inserts a wallet, reads the wallets and keeps a
/// kilobyte. Memory held grows with each attempt, so its peak is in the last.
fn retried(attempts: u32, providers: Vec<Box<dyn LifecycleProvider>>) -> [AllocationInfo; 2] {
    let answers = |attempt: u32| {
        let committed = if attempt.is_multiple_of(attempts) {
            Answer::Proceed
        } else {
            sqlstate("40001")
        };
        [
            Answer::Proceed,
            Answer::Proceed,
            Answer::Count(1),
            two_wallets(),
            committed,
        ]
    };
    let port = ScriptedPort::answering((1..=3 * attempts).flat_map(answers));
    let runtime = observed_runtime(&port, providers);
    let authority = runtime.database_login_authority();
    let plan = every_wallet(&runtime);
    let options = TxnOptions::default()
        .with_retry_policy(RetryPolicy::new(attempts))
        .with_concurrency_preference(Concurrency::Optimistic);
    let transacting = || {
        let kept = Mutex::new(Vec::with_capacity(attempts as usize));
        transact_with(&options, &runtime, &authority, &async |attempt| {
            kept.lock().unwrap().push([0_u8; 1024].to_vec());
            insert_wallet(attempt, &runtime, 9).await;
            read_wallets(attempt, &runtime, &plan).await;
        });
        assert_eq!(kept.lock().unwrap().len(), attempts as usize);
    };
    port.stop_recording();
    transacting();
    [measure(transacting), measure(transacting)]
}

#[test]
fn a_transaction_every_provider_declines_allocates_as_one_nobody_observes() {
    let totals = |allocated: [AllocationInfo; 2]| allocated.map(|info| info.count_total);
    let declining = retried(2, vec![Box::new(Accepting(false))]);
    assert_eq!(totals(declining), totals(retried(2, Vec::new())));
}

#[test]
fn observing_a_transaction_allocates_alike_for_each_attempt_and_keeps_none() {
    let added = |attempts| {
        let unobserved = retried(attempts, Vec::new());
        let observed = retried(attempts, vec![Box::new(Accepting(true))]);
        let [added, again] = [0, 1].map(|index| {
            let (observed, unobserved) = (&observed[index], &unobserved[index]);
            assert_eq!(observed.bytes_current, unobserved.bytes_current);
            let peak = observed.bytes_max.checked_signed_diff(unobserved.bytes_max);
            (observed.count_total - unobserved.count_total, peak)
        });
        assert_eq!(added, again);
        added
    };
    let [(once, _), (twice, peak), (thrice, _), (often, peak_often)] = [1, 2, 3, 9].map(added);
    let each = twice - once;
    assert_eq!((thrice, often), (once + 2 * each, once + 8 * each));
    assert_eq!(peak, peak_often);
}

/// The answers to a stream of `pages` wallets in as many pages.
fn wallet_pages(pages: i64) -> impl Iterator<Item = Answer> {
    (1..pages)
        .map(|wallet| page_of(&[wallet, wallet + 1]))
        .chain([page_of(&[pages])])
}

/// Streams every wallet in pages of one, outside any transaction.
fn stream_wallets(runtime: &Arc<Runtime<()>>, authority: &ExecutionAuthority, plan: &ReadPlan) {
    let read = StandaloneRead::begin(runtime, authority, ReadPolicy::WriterOnly).unwrap();
    let (stream, first) = read.stream(plan.clone(), 1, ReadPurpose::Wire).unwrap();
    run(drained(stream, first)).unwrap();
}

#[test]
fn an_unobserved_stream_of_three_pages_allocates_its_baseline() {
    let pages = || wallet_pages(3);
    let port = ScriptedPort::answering(pages().chain(pages()));
    let runtime = runtime(&port);
    let authority = runtime.database_login_authority();
    let plan = every_wallet(&runtime);
    let (calls, allocated) = allocations(&port, || stream_wallets(&runtime, &authority, &plan));
    let leased = |call: &&PortCall| matches!(call, PortCall::Acquire(Route::Writer));
    assert_eq!(calls.iter().filter(leased).count(), 3);
    assert_eq!(allocated, UNOBSERVED_STREAM_ALLOCATIONS);
}

#[test]
fn an_unobserved_transaction_streaming_three_pages_allocates_its_baseline() {
    let pages = || wallet_pages(3);
    let port = ScriptedPort::answering(pages().chain(pages()));
    let runtime = runtime(&port);
    let authority = runtime.database_login_authority();
    let plan = every_wallet(&runtime);
    let (_, allocated) = allocations(&port, || {
        transact(&runtime, &authority, &async |attempt| {
            let (stream, first) = attempt
                .stream(&runtime, plan.clone(), 1, ReadPurpose::Wire)
                .unwrap();
            drained(stream, first).await.unwrap();
        });
    });
    assert_eq!(
        allocated,
        UNOBSERVED_TRANSACTION_STREAM_ALLOCATIONS + ATTEMPT_MUTEXES * mutex_allocations()
    );
}

/// What the second and the third stream of `pages` pages allocate, where
/// `providers` observe them.
fn streamed_twice(pages: i64, providers: Vec<Box<dyn LifecycleProvider>>) -> [AllocationInfo; 2] {
    let port = ScriptedPort::answering((0..3).flat_map(|_| wallet_pages(pages)));
    let runtime = observed_runtime(&port, providers);
    let authority = runtime.database_login_authority();
    let plan = every_wallet(&runtime);
    let streaming = || stream_wallets(&runtime, &authority, &plan);
    port.stop_recording();
    streaming();
    [measure(streaming), measure(streaming)]
}

#[test]
fn a_stream_every_provider_declines_allocates_as_one_nobody_observes() {
    for allocated in streamed_twice(3, vec![Box::new(Accepting(false))]) {
        assert_eq!(allocated.count_total, UNOBSERVED_STREAM_ALLOCATIONS);
    }
}

#[test]
fn observing_a_stream_allocates_the_same_however_many_pages_it_reads_and_keeps_nothing() {
    let peaks = [2, 10, 200].map(|pages| {
        let unobserved = streamed_twice(pages, Vec::new());
        let observed = streamed_twice(pages, vec![Box::new(Accepting(true))]);
        let [peak, again] = [0, 1].map(|index| {
            let (observed, unobserved) = (&observed[index], &unobserved[index]);
            assert_eq!(
                observed.count_total - unobserved.count_total,
                OBSERVING_ALLOCATIONS + mutex_allocations(),
                "{pages} pages"
            );
            assert_eq!(observed.bytes_current, unobserved.bytes_current);
            observed.bytes_max.checked_signed_diff(unobserved.bytes_max)
        });
        assert_eq!(peak, again);
        peak
    });
    assert_eq!(peaks, [peaks[0]; 3]);
}

/// What the second and the third transaction that amends `width` accounts in one
/// invocation allocate, where `providers` observe them.
fn amended_twice(width: i64, providers: Vec<Box<dyn LifecycleProvider>>) -> [AllocationInfo; 2] {
    let outcomes = vec![StatementOutcome::Affected(1); usize::try_from(width).unwrap()];
    let answers =
        iter::repeat_with(|| Answer::OrderedWrites(OrderedWriteResult::Complete(outcomes.clone())));
    let port = ScriptedPort::answering(answers.take(3));
    let runtime = observed_runtime(&port, providers);
    let authority = runtime.database_login_authority();
    let amending = || {
        transact(&runtime, &authority, &async |attempt| {
            for id in 1..=width {
                let field = if id % 2 == 0 { "owner" } else { "note" };
                amend(attempt, &runtime, id, field).await;
            }
        });
    };
    port.stop_recording();
    amending();
    [measure(amending), measure(amending)]
}

#[test]
fn logging_or_measuring_a_transaction_allocates_the_same_however_many_statements_it_writes() {
    let signals = || Telemetry::builder().spans(false);
    let logging = || signals().metrics(false).build();
    let measuring = || signals().logs(false).build();
    for width in [2, 64] {
        let observed = amended_twice(width, vec![Box::new(Accepting(true))]);
        for (signal, telemetry) in [("logs", logging()), ("metrics", measuring())] {
            let told = amended_twice(width, vec![Box::new(telemetry)]);
            for (told, observed) in told.iter().zip(&observed) {
                assert_eq!(
                    told.count_total - observed.count_total,
                    TELEMETRY_ALLOCATIONS,
                    "{signal} of {width} statements"
                );
                assert_eq!(told.bytes_current, observed.bytes_current);
            }
        }
    }
}
