//! Operations of one attempt whose flushes meet, against a scripted port
//! that answers no statement at its first poll: the order of the statements
//! they present, and what a flush refused or abandoned leaves the one it met.

mod scripted_port;

use std::future::poll_fn;
use std::pin::{Pin, pin};
use std::sync::Arc;
use std::task::Poll;

use parallax_core::{
    AccessMode, AttributeDeclaration, AuthoredPayload, Bind, Binding, Concurrency, Dialect,
    DomainModel, EntityDeclaration, EntityIdentity, Error, IndexDeclaration, Location,
    ModelSelection, NeutralType, ObjectQuery, Predicate, PrimaryKeyGeneration, ReadPlan,
    ReadPolicy, ReadPurpose, RetryPolicy, Route, Runtime, ServingModel, StatedKey, StatedRevision,
    Statement, TransactionEnd, TxnAttempt, TxnOptions, Value, Version, WireInputs, WriteEvidence,
    WriteIntent, form_model,
};
use scripted_port::{Answer, PortCall, ScriptedPort, ScriptedRows, run, run_woken, yielded};

const ACCOUNT: EntityIdentity = EntityIdentity::new(None, "Account");
const WALLET: EntityIdentity = EntityIdentity::new(None, "Wallet");

/// Versioned accounts, whose code is unique, and unversioned wallets.
fn model() -> DomainModel {
    let key = || {
        AttributeDeclaration::new("id", NeutralType::Int64, None)
            .primary_key(Some(PrimaryKeyGeneration::ApplicationAssigned))
    };
    form_model(vec![
        EntityDeclaration::new(ACCOUNT)
            .table(Some("account"))
            .attributes([
                key(),
                AttributeDeclaration::new("code", NeutralType::String, None).nullable(true),
                AttributeDeclaration::new("version", NeutralType::Int64, None)
                    .optimistic_locking(true),
            ])
            .indices([IndexDeclaration::new("account_code", ["code"], true)]),
        EntityDeclaration::new(WALLET)
            .table(Some("wallet"))
            .attributes([key()]),
    ])
    .unwrap()
}

/// The operations of one attempt, which share its unit of work.
#[derive(Clone, Copy)]
struct Txn<'a> {
    attempt: &'a TxnAttempt<()>,
    runtime: &'a Runtime<()>,
}

impl Txn<'_> {
    /// Buffers an assignment of the code of account `id`, stated at
    /// `version`. Assignments of one account that another account's separates
    /// stay apart, since a unique code one releases the other may take.
    async fn recode(self, id: i64, version: i64) {
        let adopted = Arc::clone(self.attempt.adopted_selection());
        let evidence = WriteEvidence::Stated {
            entity: adopted.model().entity(&ACCOUNT).unwrap(),
            key: StatedKey::Wire(Value::Int64(id)),
            revision: StatedRevision::Version(Version::of(&Value::Int64(version)).unwrap()),
        };
        let assigned = WireInputs::default().set("code", Value::String("x".to_owned()));
        let intent = WriteIntent::Amend(Box::new(move |_| Ok(AuthoredPayload::Wire(assigned))));
        self.attempt
            .write(self.runtime, evidence, (None, None), intent)
            .await
            .unwrap();
    }

    async fn insert_wallet(self, id: i64) {
        let adopted = Arc::clone(self.attempt.adopted_selection());
        let wallets = adopted.model().entity(&WALLET).unwrap();
        let row = WireInputs::default().set("id", Value::Int64(id));
        let opening = self
            .attempt
            .open(wallets, (None, None), || AuthoredPayload::Wire(row))
            .unwrap();
        self.attempt
            .insert(self.runtime, wallets, opening)
            .await
            .unwrap();
    }

    /// Reads every object of `entity`, which flushes what is buffered first.
    async fn read(self, entity: EntityIdentity) -> Result<(), Error> {
        let adopted = Arc::clone(self.attempt.adopted_selection());
        let every = ObjectQuery::filtered(Predicate::Constant(true));
        let plan = ReadPlan::new(adopted.model().entity(&entity).unwrap(), every).unwrap();
        self.attempt
            .read(self.runtime, &plan, ReadPurpose::Wire, |_, _| Ok(()))
            .await
    }
}

/// Both futures run in one task, the first polled before the second.
async fn both<A, B>(first: impl Future<Output = A>, second: impl Future<Output = B>) -> (A, B) {
    let (mut first, mut second) = (pin!(first), pin!(second));
    let (mut left, mut right) = (None, None);
    poll_fn(|context| {
        if left.is_none()
            && let Poll::Ready(output) = first.as_mut().poll(context)
        {
            left = Some(output);
        }
        if right.is_none()
            && let Poll::Ready(output) = second.as_mut().poll(context)
        {
            right = Some(output);
        }
        if left.is_some() && right.is_some() {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    })
    .await;
    (left.unwrap(), right.unwrap())
}

/// What one poll of `future` answers, as its caller then turns elsewhere.
async fn polled<F: Future>(mut future: Pin<&mut F>) -> Poll<F::Output> {
    poll_fn(|context| Poll::Ready(future.as_mut().poll(context))).await
}

/// What a transaction running `body` on `port` returned, polled only when
/// woken.
fn transacting(port: &ScriptedPort, body: &impl AsyncFn(Txn<'_>)) -> Result<(), Error> {
    let binding = Binding::new(
        &Dialect::POSTGRES,
        "schema",
        Some(Location::new(vec!["px".to_owned()])),
        [],
        [],
        [],
    );
    let selection = ModelSelection::prepare(model(), &binding, "scripted", ()).unwrap();
    let runtime = run(Runtime::open(
        port,
        Arc::new(ServingModel::new(selection)),
        8,
        Box::new(parallax_core::Timestamp::now),
        Vec::new(),
    ))
    .unwrap();
    let options = TxnOptions::default()
        .with_retry_policy(RetryPolicy::new(0))
        .with_concurrency_preference(Concurrency::Optimistic);
    let runtime = &runtime;
    run_woken(runtime.run_txn(
        &runtime.database_login_authority(),
        AccessMode::ReadWrite,
        ReadPolicy::WriterOnly,
        &options,
        |attempt: TxnAttempt<()>| async move {
            body(Txn {
                attempt: &attempt,
                runtime,
            })
            .await;
            (attempt, Ok(()))
        },
    ))
}

/// A statement a transaction presented.
#[derive(Debug, PartialEq)]
enum Presented {
    Write(Statement),
    /// A read of this table.
    Read(&'static str),
}

/// What the transaction on `port` presented between its begin and its end,
/// and how it ended.
fn presented(port: &ScriptedPort) -> (Vec<Presented>, TransactionEnd) {
    let calls = port.calls();
    let Some(([PortCall::Acquire(Route::Writer), PortCall::Begin], calls)) =
        calls.split_first_chunk()
    else {
        panic!("a transaction begins on the writer: {calls:?}");
    };
    let Some((calls, [PortCall::Finish(end), PortCall::Release])) = calls.split_last_chunk() else {
        panic!("the transaction ends: {calls:?}");
    };
    let presented = calls
        .iter()
        .map(|call| match call {
            PortCall::Count(statement) => Presented::Write(statement.clone()),
            PortCall::Pipeline(statements) => Presented::Read(
                ["account", "wallet"]
                    .into_iter()
                    .find(|table| statements[0].sql().contains(&format!("px.{table}")))
                    .unwrap(),
            ),
            call => panic!("a write or a read: {call:?}"),
        })
        .collect();
    (presented, *end)
}

/// The update assigning the code of account `id`, which stands at `version`.
fn recoded(id: i64, version: i64) -> Presented {
    let binds = [
        Value::String("x".to_owned()),
        Value::Int64(version + 1),
        Value::Int64(id),
        Value::Int64(version),
    ];
    Presented::Write(Statement::new(
        "update px.account set code = ?, version = ? where id = ? and version = ?",
        binds.map(Bind::Scalar).to_vec(),
    ))
}

fn wallet_inserted(id: i64) -> Presented {
    Presented::Write(Statement::new(
        "insert into px.wallet(id) values (?)",
        vec![Bind::Scalar(Value::Int64(id))],
    ))
}

fn no_rows() -> Answer {
    Answer::Pipeline(vec![ScriptedRows::Held(Vec::new())])
}

#[test]
fn a_read_met_by_a_running_flush_reads_once_that_flush_has_run_whole() {
    let port = ScriptedPort::answering([
        Answer::Count(1),
        Answer::Count(1),
        Answer::Count(1),
        no_rows(),
        no_rows(),
    ]);
    transacting(&port, &async |txn| {
        txn.recode(1, 1).await;
        txn.recode(2, 1).await;
        txn.recode(1, 1).await;
        let (first, second) = both(txn.read(WALLET), txn.read(ACCOUNT)).await;
        first.unwrap();
        second.unwrap();
    })
    .unwrap();
    assert_eq!(
        presented(&port),
        (
            vec![
                recoded(1, 1),
                recoded(2, 1),
                recoded(1, 2),
                Presented::Read("wallet"),
                Presented::Read("account"),
            ],
            TransactionEnd::Commit
        ),
        "the second read follows both stages of the flush the first began"
    );
}

#[test]
fn a_flush_met_by_a_running_one_takes_no_stage_from_it() {
    let port = ScriptedPort::answering([
        Answer::Count(1),
        Answer::Count(1),
        Answer::Count(1),
        no_rows(),
        Answer::Count(1),
        no_rows(),
    ]);
    transacting(&port, &async |txn| {
        txn.recode(1, 1).await;
        txn.recode(2, 1).await;
        txn.recode(1, 1).await;
        let (first, second) = both(txn.read(WALLET), async {
            txn.insert_wallet(9).await;
            txn.read(ACCOUNT).await
        })
        .await;
        first.unwrap();
        second.unwrap();
    })
    .unwrap();
    assert_eq!(
        presented(&port),
        (
            vec![
                recoded(1, 1),
                recoded(2, 1),
                recoded(1, 2),
                Presented::Read("wallet"),
                wallet_inserted(9),
                Presented::Read("account"),
            ],
            TransactionEnd::Commit
        ),
        "the first flush runs its later stage, and the insertion admitted meanwhile follows it"
    );
}

#[test]
fn a_flush_refused_at_a_later_stage_leaves_none_for_the_flush_it_met() {
    let last = i64::MAX - 1;
    let port = ScriptedPort::answering([
        Answer::Count(1),
        Answer::Count(1),
        Answer::Count(1),
        no_rows(),
        Answer::Count(1),
        Answer::Count(1),
    ]);
    let ended = transacting(&port, &async |txn| {
        for id in [5, 6, 7] {
            txn.recode(id, 1).await;
        }
        let (first, second) = both(txn.read(WALLET), async {
            for _ in 0..2 {
                txn.recode(1, last).await;
                txn.recode(2, 1).await;
            }
            txn.recode(1, last).await;
            txn.read(ACCOUNT).await
        })
        .await;
        first.unwrap();
        assert_eq!(second.unwrap_err().code(), "version-exhausted");
    });
    assert_eq!(ended.unwrap_err().code(), "version-exhausted");
    assert_eq!(
        presented(&port),
        (
            vec![
                recoded(5, 1),
                recoded(6, 1),
                recoded(7, 1),
                Presented::Read("wallet"),
                recoded(1, last),
                recoded(2, 1),
            ],
            TransactionEnd::Rollback
        )
    );
}

#[test]
fn every_flush_waiting_for_one_refused_midway_is_refused_with_its_failure() {
    let last = i64::MAX - 1;
    let port = ScriptedPort::answering([Answer::Count(1), Answer::Count(1)]);
    let ended = transacting(&port, &async |txn| {
        for _ in 0..2 {
            txn.recode(1, last).await;
            txn.recode(2, 1).await;
        }
        txn.recode(1, last).await;
        let (running, waiting) = both(
            txn.read(WALLET),
            Box::pin(both(txn.read(ACCOUNT), txn.read(ACCOUNT))),
        )
        .await;
        for refused in [running, waiting.0, waiting.1] {
            assert_eq!(refused.unwrap_err().code(), "version-exhausted");
        }
    });
    assert_eq!(ended.unwrap_err().code(), "version-exhausted");
    assert_eq!(
        presented(&port),
        (
            vec![recoded(1, last), recoded(2, 1)],
            TransactionEnd::Rollback
        )
    );
}

#[test]
fn a_flush_waiting_for_an_abandoned_one_is_refused() {
    let port = ScriptedPort::answering([Answer::Count(1)]);
    let ended = transacting(&port, &async |txn| {
        txn.recode(1, 1).await;
        let mut running = Box::pin(txn.read(WALLET));
        assert!(polled(running.as_mut()).await.is_pending());
        let (waiting, ()) = both(txn.read(ACCOUNT), async {
            yielded().await;
            drop(running);
        })
        .await;
        assert_eq!(waiting.unwrap_err().code(), "attempt-rollback-only");
    });
    assert_eq!(ended.unwrap_err().code(), "attempt-rollback-only");
    assert_eq!(
        presented(&port),
        (vec![recoded(1, 1)], TransactionEnd::Rollback)
    );
}

#[test]
fn abandoning_a_flush_that_waits_dooms_the_attempt_and_leaves_the_running_one_whole() {
    let port = ScriptedPort::answering([Answer::Count(1), no_rows()]);
    let ended = transacting(&port, &async |txn| {
        txn.recode(1, 1).await;
        let mut running = pin!(txn.read(WALLET));
        assert!(polled(running.as_mut()).await.is_pending());
        let mut waiting = Box::pin(txn.read(ACCOUNT));
        assert!(polled(waiting.as_mut()).await.is_pending());
        drop(waiting);
        running.await.unwrap();
    });
    assert_eq!(ended.unwrap_err().code(), "attempt-rollback-only");
    assert_eq!(
        presented(&port),
        (
            vec![recoded(1, 1), Presented::Read("wallet")],
            TransactionEnd::Rollback
        )
    );
}
