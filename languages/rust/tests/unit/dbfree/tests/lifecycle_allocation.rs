//! What an operation allocates, from its start to its end over a scripted
//! port. The counts are exact, so an allocation made for an observer that is
//! not there would raise them. They hold what the caller and the port's contract
//! allocate too, so a change to either, or to the engine, that adds or removes an
//! allocation on purpose updates them. What observing adds is counted apart.

mod scripted_port;

use std::iter;
use std::sync::{Arc, Mutex};

use allocation_counter::{AllocationInfo, measure};
use parallax_core::{
    AccessMode, AttributeDeclaration, AuthoredPayload, Binding, BoxError, Concurrency, Dialect,
    DomainModel, EntityDeclaration, EntityIdentity, Error, ExecutionAuthority, ExecutionEvent,
    LifecycleHandler, LifecycleProvider, Location, ModelSelection, NeutralType, ObjectQuery,
    OrderedWriteResult, Predicate, PrimaryKeyGeneration, ReadPlan, ReadPolicy, ReadPurpose,
    RootExecution, Route, Runtime, ServingModel, StandaloneRead, StatedKey, StatedRevision,
    StatementOutcome, TransactionEnd, TxnAttempt, TxnOptions, Value, Version, WireInputs,
    WriteEvidence, WriteIntent, form_model,
};
use scripted_port::{Answer, PortCall, ScriptedPort, ScriptedRows, run};

const ACCOUNT: EntityIdentity = EntityIdentity::new(None, "Account");
const WALLET: EntityIdentity = EntityIdentity::new(None, "Wallet");

const UNOBSERVED_READ_ALLOCATIONS: u64 = 28;
const UNOBSERVED_TRANSACTION_ALLOCATIONS: u64 = 30;
const UNOBSERVED_FLUSH_ALLOCATIONS: u64 = 191;

/// What observing a read allocates for a handler that allocates nothing: its
/// root, that root's handlers and its open activities. It locks one mutex too.
const OBSERVING_ALLOCATIONS: u64 = 3;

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

/// Versioned accounts and unversioned wallets.
fn model() -> DomainModel {
    let key = || {
        AttributeDeclaration::new("id", NeutralType::Int64, None)
            .primary_key(Some(PrimaryKeyGeneration::ApplicationAssigned))
    };
    let text = |name| AttributeDeclaration::new(name, NeutralType::String, None).nullable(true);
    form_model(vec![
        EntityDeclaration::new(ACCOUNT)
            .table(Some("account"))
            .attributes([
                key(),
                text("owner"),
                text("note"),
                AttributeDeclaration::new("version", NeutralType::Int64, None)
                    .optimistic_locking(true),
            ]),
        EntityDeclaration::new(WALLET)
            .table(Some("wallet"))
            .attributes([key()]),
    ])
    .unwrap()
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
    let selection = ModelSelection::prepare(model(), &binding, "scripted", ()).unwrap();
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
    run(runtime.run_txn(
        authority,
        AccessMode::ReadWrite,
        ReadPolicy::WriterOnly,
        &options,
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
    let intent = WriteIntent::Amend(Box::new(move |_| Ok(AuthoredPayload::Wire(assigned))));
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
            attempt.read(&runtime, &plan).await.map(drop).unwrap();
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
            attempt.read(&runtime, &plan).await.map(drop).unwrap();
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
