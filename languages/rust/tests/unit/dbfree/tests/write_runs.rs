//! A flush's runs of single-row effects against a scripted port: which
//! statements share an ordered invocation, and how the results no database
//! answers are judged and ranked.

mod scripted_port;

use std::sync::Arc;

use parallax_core::{
    AccessMode, AttributeDeclaration, AuthoredPayload, Bind, Binding, Concurrency, DatabaseError,
    Dialect, DomainModel, EntityDeclaration, EntityIdentity, EntityRow, Error, ErrorKind,
    IndexDeclaration, Location, ModelSelection, NativeFailure, NeutralType, ObjectQuery,
    OrderedWriteResult, Origin, PortError, Predicate, PrimaryKeyGeneration, ReadPlan, ReadPolicy,
    ReadPurpose, RetryPolicy, Route, Runtime, ServingModel, Source, StatedKey, StatedRevision,
    Statement, StatementOutcome, TransactionEnd, TxnAttempt, TxnOptions, Value, Version,
    WireInputs, WriteEvidence, WriteIntent, form_model,
};
use scripted_port::{Answer, PortCall, ScriptedPort, ScriptedRows, run};

const ACCOUNT: EntityIdentity = EntityIdentity::new(None, "Account");
const WALLET: EntityIdentity = EntityIdentity::new(None, "Wallet");

/// Versioned accounts, whose code is unique, and unversioned wallets.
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
                text("code"),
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

/// A write of a transaction, in the order it is buffered.
#[derive(Debug, Clone, Copy)]
enum Write {
    /// Assigns each of these fields of an account the text `x`.
    Amend(i64, &'static [&'static str]),
    Delete(i64),
    InsertWallet(i64),
    /// Deletes a wallet the transaction read.
    DeleteWallet(i64),
}

/// What a transaction flushing `writes` at its commit on `port` returned.
fn flushing(port: &ScriptedPort, writes: &[Write]) -> Result<(), Error> {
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
    run(runtime.run_txn(
        &runtime.database_login_authority(),
        AccessMode::ReadWrite,
        ReadPolicy::WriterOnly,
        &options,
        |attempt: TxnAttempt<()>| async move {
            let reads = |write: &Write| matches!(write, Write::DeleteWallet(_));
            let wallets = if writes.iter().any(reads) {
                Some(read_wallets(&attempt, runtime).await)
            } else {
                None
            };
            for write in writes {
                buffer(&attempt, runtime, *write, wallets).await.unwrap();
            }
            (attempt, Ok(()))
        },
    ))
}

/// The origin of the wallets `attempt` reads.
async fn read_wallets(attempt: &TxnAttempt<()>, runtime: &Runtime<()>) -> Origin {
    let adopted = attempt.adopted_selection();
    let every = ObjectQuery::filtered(Predicate::Constant(true));
    let plan = ReadPlan::new(adopted.model().entity(&WALLET).unwrap(), every).unwrap();
    attempt
        .read(runtime, &plan, ReadPurpose::Wire, |_, origin| Ok(origin))
        .await
        .unwrap()
}

async fn buffer(
    attempt: &TxnAttempt<()>,
    runtime: &Runtime<()>,
    write: Write,
    read: Option<Origin>,
) -> Result<(), Error> {
    let adopted = Arc::clone(attempt.adopted_selection());
    let [accounts, wallets] =
        [&ACCOUNT, &WALLET].map(|identity| adopted.model().entity(identity).unwrap());
    let account = |id| WriteEvidence::Stated {
        entity: accounts,
        key: StatedKey::Wire(Value::Int64(id)),
        revision: StatedRevision::Version(Version::of(&Value::Int64(1)).unwrap()),
    };
    match write {
        Write::Amend(id, fields) => {
            let assigned = fields.iter().fold(WireInputs::default(), |inputs, name| {
                inputs.set(*name, Value::String("x".to_owned()))
            });
            let intent = WriteIntent::Amend(Box::new(move |_| Ok(AuthoredPayload::Wire(assigned))));
            attempt
                .write(runtime, account(id), (None, None), intent)
                .await
        }
        Write::Delete(id) => {
            let intent = WriteIntent::Delete;
            attempt
                .write(runtime, account(id), (None, None), intent)
                .await
        }
        Write::InsertWallet(id) => {
            let row = WireInputs::default().set("id", Value::Int64(id));
            let opening = attempt.open(wallets, (None, None), || AuthoredPayload::Wire(row))?;
            attempt.insert(runtime, wallets, opening).await.map(drop)
        }
        Write::DeleteWallet(id) => {
            let key = wallets.key_fields().map(|field| (field, Value::Int64(id)));
            let row: EntityRow = key.collect();
            let source = Source::new(runtime.id(), read.unwrap(), wallets, &row, None);
            let evidence = WriteEvidence::Source(source);
            attempt
                .write(runtime, evidence, (None, None), WriteIntent::Delete)
                .await
        }
    }
}

/// The update assigning `fields` of account `id`, which stands at `version`.
fn amended_from(version: i64, id: i64, fields: &[&str]) -> Statement {
    let assigned = [fields, &["version"]].concat().join(" = ?, ");
    let sql = format!("update px.account set {assigned} = ? where id = ? and version = ?");
    let texts = fields.iter().map(|_| Value::String("x".to_owned()));
    let binds = texts.chain([version + 1, id, version].map(Value::Int64));
    Statement::new(sql, binds.map(Bind::Scalar).collect())
}

fn amended(id: i64, fields: &[&str]) -> Statement {
    amended_from(1, id, fields)
}

/// The deletion of account `id`, which stands at version 1.
fn deleted(id: i64) -> Statement {
    let binds = [id, 1].map(Value::Int64).map(Bind::Scalar);
    Statement::new(
        "delete from px.account where id = ? and version = ?",
        binds.to_vec(),
    )
}

fn affecting(rows: impl IntoIterator<Item = u64>) -> Vec<StatementOutcome> {
    rows.into_iter().map(StatementOutcome::Affected).collect()
}

/// Every one of `statements` statements changed its row.
fn succeeding(statements: usize) -> Answer {
    let counts = std::iter::repeat_n(1, statements);
    Answer::OrderedWrites(OrderedWriteResult::Complete(affecting(counts)))
}

/// The calls of a transaction that committed, between its begin and its end.
fn committed(port: &ScriptedPort, writes: &[Write]) -> Vec<PortCall> {
    flushing(port, writes).unwrap();
    let calls = port.calls();
    let Some(([PortCall::Acquire(Route::Writer), PortCall::Begin], calls)) =
        calls.split_first_chunk()
    else {
        panic!("a transaction begins on the writer: {calls:?}");
    };
    let Some((calls, [PortCall::Finish(TransactionEnd::Commit), PortCall::Release])) =
        calls.split_last_chunk()
    else {
        panic!("the transaction commits: {calls:?}");
    };
    calls.to_vec()
}

#[test]
fn unlike_effects_go_in_one_invocation_which_an_insert_ends() {
    let port = ScriptedPort::answering([succeeding(2), Answer::Count(1), Answer::Count(1)]);
    let calls = committed(
        &port,
        &[
            Write::Amend(1, &["owner"]),
            Write::Amend(2, &["note"]),
            Write::InsertWallet(9),
            Write::Delete(3),
        ],
    );
    let inserted = Statement::new(
        "insert into px.wallet(id) values (?)",
        vec![Bind::Scalar(Value::Int64(9))],
    );
    assert_eq!(
        calls,
        [
            PortCall::OrderedWrites(vec![amended(1, &["owner"]), amended(2, &["note"])]),
            PortCall::Count(inserted),
            PortCall::Count(deleted(3)),
        ]
    );
}

#[test]
fn a_grouped_effect_ends_a_run_and_a_lone_effect_before_it_goes_alone() {
    let ordinals = ScriptedRows::Held(vec![vec![Value::Int64(1)], vec![Value::Int64(2)]]);
    let port = ScriptedPort::answering([Answer::Count(1), Answer::Rows(ordinals), succeeding(2)]);
    let calls = committed(
        &port,
        &[
            Write::Amend(1, &["note"]),
            Write::Amend(2, &["owner"]),
            Write::Amend(3, &["owner"]),
            Write::Amend(4, &["note"]),
            Write::Amend(5, &["owner", "note"]),
        ],
    );
    let [
        PortCall::Count(alone),
        PortCall::Rows(grouped),
        PortCall::OrderedWrites(run),
    ] = &calls[..]
    else {
        panic!("a count, a grouped effect and a run: {calls:?}");
    };
    assert_eq!(*alone, amended(1, &["note"]));
    assert!(
        grouped.binds().contains(&Bind::Array(
            NeutralType::Int64,
            [2, 3].map(Value::Int64).to_vec()
        )),
        "{grouped:?}"
    );
    assert_eq!(
        *run,
        [amended(4, &["note"]), amended(5, &["owner", "note"])]
    );
}

#[test]
fn a_statement_over_the_keys_of_several_writes_ends_a_run() {
    let wallets = [1, 2].map(|id| vec![Value::Int64(id)]).to_vec();
    let port = ScriptedPort::answering([
        Answer::Pipeline(vec![ScriptedRows::Held(wallets)]),
        succeeding(2),
        Answer::Count(2),
        Answer::Count(1),
    ]);
    let calls = committed(
        &port,
        &[
            Write::Amend(1, &["owner"]),
            Write::Amend(2, &["note"]),
            Write::DeleteWallet(1),
            Write::DeleteWallet(2),
            Write::Delete(3),
        ],
    );
    let collapsed = Statement::new(
        "delete from px.wallet where id = any(cast(? as bigint[]))",
        vec![Bind::Array(
            NeutralType::Int64,
            [1, 2].map(Value::Int64).to_vec(),
        )],
    );
    assert!(matches!(calls[0], PortCall::Pipeline(_)), "{calls:?}");
    assert_eq!(
        calls[1..],
        [
            PortCall::OrderedWrites(vec![amended(1, &["owner"]), amended(2, &["note"])]),
            PortCall::Count(collapsed),
            PortCall::Count(deleted(3)),
        ]
    );
}

#[test]
fn a_run_ends_with_its_write_group() {
    let port = ScriptedPort::answering([succeeding(2), Answer::Count(1)]);
    let calls = committed(
        &port,
        &[
            Write::Amend(1, &["code"]),
            Write::Amend(2, &["code"]),
            Write::Amend(1, &["code"]),
        ],
    );
    assert_eq!(
        calls,
        [
            PortCall::OrderedWrites(vec![amended(1, &["code"]), amended(2, &["code"])]),
            PortCall::Count(amended_from(2, 1, &["code"])),
        ],
        "the first account takes a code the second released, in a later group"
    );
}

/// Amendments of accounts 1 to `last`, each unlike its neighbours.
fn unlike(last: i64) -> Vec<(i64, &'static [&'static str])> {
    (1..=last)
        .zip([&["owner"][..], &["note"]].into_iter().cycle())
        .collect()
}

#[test]
fn a_run_holds_at_most_64_statements() {
    let port = ScriptedPort::answering([succeeding(64), Answer::Count(1)]);
    let amendments = unlike(65);
    let writes: Vec<Write> = amendments
        .iter()
        .map(|&(id, fields)| Write::Amend(id, fields))
        .collect();
    let mut statements: Vec<Statement> = amendments
        .iter()
        .map(|&(id, fields)| amended(id, fields))
        .collect();
    let last = statements.pop().unwrap();
    assert_eq!(
        committed(&port, &writes),
        [PortCall::OrderedWrites(statements), PortCall::Count(last)]
    );
}

#[test]
fn a_connection_without_the_operation_runs_each_effect_of_a_run_alone() {
    let port = ScriptedPort::answering([Answer::Count(1), Answer::Count(1), Answer::Count(1)]);
    let calls = committed(
        &port,
        &[
            Write::Amend(1, &["owner"]),
            Write::Amend(2, &["note"]),
            Write::Delete(3),
        ],
    );
    assert_eq!(
        calls,
        [
            PortCall::Count(amended(1, &["owner"])),
            PortCall::Count(amended(2, &["note"])),
            PortCall::Count(deleted(3)),
        ]
    );
}

/// A run of three effects then an insertion.
const RUN_THEN_INSERTION: [Write; 4] = [
    Write::Amend(1, &["owner"]),
    Write::Amend(2, &["note"]),
    Write::Delete(3),
    Write::InsertWallet(9),
];

/// What a transaction writing [`RUN_THEN_INSERTION`] fails with where its run
/// is answered `result`, having presented nothing after the run.
fn failing(result: OrderedWriteResult) -> Error {
    let port = ScriptedPort::answering([
        Answer::Proceed,
        Answer::Proceed,
        Answer::OrderedWrites(result),
    ]);
    let failure = flushing(&port, &RUN_THEN_INSERTION).unwrap_err();
    let calls = port.calls();
    assert!(
        matches!(
            calls[..],
            [
                PortCall::Acquire(Route::Writer),
                PortCall::Begin,
                PortCall::OrderedWrites(_),
                PortCall::Finish(TransactionEnd::Rollback),
                PortCall::Release,
            ]
        ),
        "{calls:?}"
    );
    failure
}

/// A database failure with this SQLSTATE.
fn sqlstate(code: &str) -> PortError {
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

/// An invocation interrupted after `confirmed`.
fn interrupted(
    confirmed: Vec<StatementOutcome>,
    unconfirmed_count: usize,
    unsent_count: usize,
) -> OrderedWriteResult {
    OrderedWriteResult::Interrupted {
        confirmed,
        unconfirmed_count,
        unsent_count,
        error: sqlstate("08006"),
    }
}

#[test]
fn a_result_that_contradicts_the_statements_presented_outranks_the_shortfall_it_reports() {
    let shortfall = || affecting([0]);
    let unexplained = || vec![StatementOutcome::Affected(0), StatementOutcome::NotExecuted];
    for (result, problem) in [
        (
            OrderedWriteResult::Complete(affecting([0, 1])),
            "answers 2 outcomes for 3 statements",
        ),
        (
            OrderedWriteResult::Complete(affecting([0, 1, 1, 1])),
            "answers 4 outcomes for 3 statements",
        ),
        (
            interrupted(shortfall(), 1, 0),
            "divides 3 statements into 1 confirmed, 1 unconfirmed and 0 unsent",
        ),
        (
            interrupted(shortfall(), usize::MAX, 3),
            "divides 3 statements into 1 confirmed, 18446744073709551615 unconfirmed and 3 unsent",
        ),
        (
            OrderedWriteResult::Complete([unexplained(), affecting([1])].concat()),
            "reports statement 1 not executed after no confirmed failure",
        ),
        (
            interrupted(unexplained(), 1, 0),
            "reports statement 1 not executed after no confirmed failure",
        ),
    ] {
        let failure = failing(result);
        assert_eq!(
            (failure.kind(), failure.code(), failure.is_transient()),
            (
                ErrorKind::Internal,
                "write-result-integrity-violated",
                false
            )
        );
        assert!(
            failure
                .to_string()
                .contains(&format!("an ordered write result {problem}")),
            "{failure}"
        );
    }
}

#[test]
fn the_first_outcome_that_fails_its_step_is_the_run_s_and_an_interruption_comes_last() {
    let refused = || StatementOutcome::Failed(sqlstate("23505"));
    let shortfall = "write-precondition-failed";
    let failed = "database-statement-failed";
    for (result, code, native_code) in [
        (
            OrderedWriteResult::Complete(vec![
                StatementOutcome::Affected(0),
                refused(),
                StatementOutcome::NotExecuted,
            ]),
            shortfall,
            None,
        ),
        (interrupted(affecting([1, 0]), 1, 0), shortfall, None),
        (
            OrderedWriteResult::Complete(affecting([1, 2, 0])),
            "cardinality-corruption",
            None,
        ),
        (
            interrupted(vec![StatementOutcome::Affected(1), refused()], 1, 0),
            failed,
            Some("23505"),
        ),
        (interrupted(affecting([1]), 1, 1), failed, Some("08006")),
    ] {
        let failure = failing(result);
        let native = failure
            .as_database_error()
            .and_then(DatabaseError::native_code);
        assert_eq!((failure.code(), native), (code, native_code), "{failure}");
    }
}
