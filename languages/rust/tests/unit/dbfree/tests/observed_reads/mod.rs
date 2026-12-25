#![allow(
    dead_code,
    reason = "each test binary uses its own share of these reads"
)]

use std::sync::Arc;

use parallax_core::{
    AccessMode, Assignments, AttributeDeclaration, AuthoredPayload, Binding, Cardinality, Dialect,
    DomainModel, EntityDeclaration, EntityIdentity, EntityReference, Error, IncludePath,
    KeySequence, LifecycleProvider, Location, ModelSelection, NeutralType, ObjectQuery, Path,
    Predicate, PrimaryKeyGeneration, ReadPlan, ReadPolicy, ReadPurpose, RelationshipDeclaration,
    Runtime, ServingModel, StandaloneRead, StatedKey, StatedRevision, StreamAfterPage, StreamRead,
    Timestamp, TransactionError, TxnAttempt, TxnOptions, Value, Version, WireInputs, WriteEvidence,
    WriteIntent, form_model,
};

use crate::scripted_port::{Answer, ScriptedPort, ScriptedRows, run};

pub const ORDER: EntityIdentity = EntityIdentity::new(Some("sales"), "Order");
const ITEM: EntityIdentity = EntityIdentity::new(Some("sales"), "Item");
pub const TICKET: EntityIdentity = EntityIdentity::new(Some("sales"), "Ticket");
pub const ACCOUNT: EntityIdentity = EntityIdentity::new(Some("sales"), "Account");

/// Orders holding items and notes, each of which is an item, and accounts that
/// share an order's key, tickets, whose keys a sequence allocates, and versioned
/// accounts.
fn model() -> DomainModel {
    let key = || {
        AttributeDeclaration::new("id", NeutralType::Int64, None)
            .primary_key(Some(PrimaryKeyGeneration::ApplicationAssigned))
    };
    let text = |name| AttributeDeclaration::new(name, NeutralType::String, None).nullable(true);
    let held = |name, entity, key| {
        RelationshipDeclaration::defining(
            name,
            Cardinality::OneToMany,
            "id",
            EntityReference::Exact(entity),
            key,
            false,
        )
    };
    form_model(vec![
        EntityDeclaration::new(ORDER)
            .table(Some("orders"))
            .attributes([key()])
            .relationships([
                held("items", ITEM, "orderId"),
                held("notes", ITEM, "orderId"),
                held("accounts", ACCOUNT, "id"),
            ]),
        EntityDeclaration::new(ITEM)
            .table(Some("item"))
            .attributes([
                key(),
                AttributeDeclaration::new("orderId", NeutralType::Int64, None),
            ]),
        EntityDeclaration::new(TICKET)
            .table(Some("ticket"))
            .attributes([
                AttributeDeclaration::new("id", NeutralType::Int64, None).primary_key(Some(
                    PrimaryKeyGeneration::KeySequence(KeySequence::new(
                        "ticket_ids",
                        None,
                        None,
                        None,
                    )),
                )),
            ]),
        EntityDeclaration::new(ACCOUNT)
            .table(Some("account"))
            .attributes([
                key(),
                text("owner"),
                text("note"),
                AttributeDeclaration::new("version", NeutralType::Int64, None)
                    .optimistic_locking(true),
            ]),
    ])
    .unwrap()
}

/// A root over `port` that `providers` observe.
pub fn runtime(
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
        Box::new(Timestamp::now),
        providers,
    );
    Arc::new(run(opening).unwrap())
}

/// Every order, with what `included` reaches from each.
pub fn orders(runtime: &Runtime<()>, included: &[&'static str]) -> ReadPlan {
    let query = ObjectQuery {
        includes: included
            .iter()
            .map(|name| IncludePath {
                applies_to: None,
                segments: vec![Path::field(name).into()],
            })
            .collect(),
        ..ObjectQuery::filtered(Predicate::Constant(true))
    };
    ReadPlan::new(runtime.adopt().model().entity(&ORDER).unwrap(), query).unwrap()
}

/// Reads every order alone, publishing nothing.
pub async fn read_orders(runtime: &Arc<Runtime<()>>) -> Result<(), Error> {
    read(runtime, &[], || Ok(())).await
}

/// Reads every order with what `included` reaches, publishing as `publish`
/// does.
pub async fn read(
    runtime: &Arc<Runtime<()>>,
    included: &[&'static str],
    publish: impl FnOnce() -> Result<(), Error>,
) -> Result<(), Error> {
    let authority = runtime.database_login_authority();
    StandaloneRead::begin(runtime, &authority, ReadPolicy::WriterOnly)?
        .read(&orders(runtime, included), ReadPurpose::Wire, |_, _| {
            publish()
        })
        .await
}

/// Streams every order alone, in pages of `size`, to the stream's end.
pub async fn stream_orders(runtime: &Arc<Runtime<()>>, size: u64) -> Result<(), Error> {
    let authority = runtime.database_login_authority();
    let read = StandaloneRead::begin(runtime, &authority, ReadPolicy::WriterOnly)?;
    let (stream, first) = read.stream(orders(runtime, &[]), size, ReadPurpose::Wire)?;
    drained(stream, first).await
}

/// Reads each page of `stream` from `first` on, publishing nothing, and says
/// how it ended.
pub async fn drained(stream: StreamRead<'_, ()>, first: ReadPlan) -> Result<(), Error> {
    let mut page = first;
    let failure = loop {
        match stream.page(&page).await {
            Err(failure) => break failure,
            Ok((fetched, _)) => match fetched.after_page(page) {
                StreamAfterPage::Continues(next) => page = next,
                StreamAfterPage::Exhausted => {
                    stream.exhausted();
                    return Ok(());
                }
                StreamAfterPage::Fails(failure) => break failure,
            },
        }
    };
    stream.failed(&failure);
    Err(failure)
}

/// Runs `body` in each attempt of a transaction in `access` mode.
pub async fn transact<E: TransactionError>(
    runtime: &Arc<Runtime<()>>,
    access: AccessMode,
    options: &TxnOptions,
    body: impl AsyncFn(&TxnAttempt<()>) -> Result<(), E>,
) -> Result<(), E> {
    let body = &body;
    let authority = runtime.database_login_authority();
    let transaction = runtime.run_txn(
        &authority,
        access,
        ReadPolicy::WriterOnly,
        options,
        |attempt: TxnAttempt<()>| async move {
            let returned = body(&attempt).await;
            (attempt, returned)
        },
    );
    transaction.await
}

/// Assigns `field` of account `id`, stated at version 1, in `attempt`.
pub async fn amend(
    runtime: &Arc<Runtime<()>>,
    attempt: &TxnAttempt<()>,
    id: i64,
    field: &'static str,
) -> Result<(), Error> {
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
    attempt.write(runtime, evidence, (None, None), intent).await
}

/// The answer to a stream page's root statement, whose rows hold these keys and
/// where each stands in the stream's order.
pub fn page_of(keys: &[i64]) -> Answer {
    let rows = keys.iter().map(|key| vec![Value::Int64(*key); 2]).collect();
    Answer::Pipeline(vec![ScriptedRows::Held(rows)])
}

/// The answer to a pipeline whose statements answer these rows of integers.
pub fn answering<const N: usize>(rows: [&[&[i64]]; N]) -> Answer {
    Answer::Pipeline(rows.map(held).into())
}

pub fn held(rows: &[&[i64]]) -> ScriptedRows {
    let row = |row: &&[i64]| row.iter().map(|value| Value::Int64(*value)).collect();
    ScriptedRows::Held(rows.iter().map(row).collect())
}
