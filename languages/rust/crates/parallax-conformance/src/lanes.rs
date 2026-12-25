//! A modeled case driven through the shipped Wire API and observed through a
//! lifecycle provider: on a database the fixture crate provisions for `run`,
//! on the stand-in for `compile`, and on a port that fails every statement for
//! the run of a rejected write or query.

use std::future::{Future, IntoFuture};
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;

use parallax::{
    Cardinality, Column, ColumnType, Database, DomainModel, EntityMetadata, Readable,
    RelationshipKind, RelationshipMetadata, ScopedDatabase, ServingModel, Value, WireQuery,
    prepare_model,
};
use parallax_core::{Bind, Binding, DatabaseAdapter, ResolvedBinding, WIRE_TYPE_KEY};
use parallax_fixture_db::{PINNED_POSTGRES, Provisioner, TestDatabase};
use parallax_postgres::{PostgresAdapter, PostgresBinding};
use parallax_yaml_json::{Integer, JsonValue, Mapping, from_value, parse_json};

use super::clock::ScriptedClock;
use super::lifecycle_observation::{Activity, Call, Ledger, Purpose};
use super::options::Options;
use super::standin::{OfflineAdapter, RefusingConnection, Standin, StandinConnection};
use super::{conflict, fixtures, reads, scenario, sessions, writes};
use crate::case::Case;
use crate::corpus::{self, Unassembled};
use crate::wire;

/// One statement the run presented to the database, under the case pointer
/// of the step that presented it, and what it served where that was other
/// than its step's own read or write.
#[derive(Debug, Clone, PartialEq)]
pub struct Emission {
    pub pointer: String,
    pub purpose: Option<&'static str>,
    pub sql: String,
    pub binds: Vec<JsonValue>,
    /// The Database Call that presented it, where a Database made one.
    pub(crate) call: Option<Activity>,
}

impl Emission {
    pub(super) fn of(pointer: impl Into<String>, call: &Call) -> Self {
        let statement = &call.statement;
        Self {
            pointer: pointer.into(),
            purpose: (call.purpose == Purpose::Reservation).then_some("reservation"),
            sql: statement.sql().to_string(),
            binds: statement
                .binds()
                .iter()
                .map(|bind| match bind {
                    Bind::Scalar(value) => wire::literal(value),
                    Bind::Array(_, values) => {
                        JsonValue::Sequence(values.iter().map(wire::literal).collect())
                    }
                    Bind::TemporalBound(bound) => wire::bound(*bound),
                    Bind::TemporalBounds(bounds) => {
                        JsonValue::Sequence(bounds.iter().copied().map(wire::bound).collect())
                    }
                    Bind::Native(_) => {
                        unreachable!("only stored data outside conforming DDL binds undecoded")
                    }
                    Bind::Json(text) => document(text.as_deref()),
                    Bind::JsonArray(texts) => JsonValue::Sequence(
                        texts.iter().map(|text| document(text.as_deref())).collect(),
                    ),
                })
                .collect(),
            call: Some(call.activity),
        }
    }
}

/// A document bind as the JSON it carries, null for SQL NULL.
fn document(text: Option<&str>) -> JsonValue {
    text.map_or(JsonValue::Null, |text| {
        parse_json(text).unwrap_or_else(|_| unreachable!("a document binds JSON text"))
    })
}

/// What a run observed: the statements it presented, and the observations
/// object a `run` envelope reports.
#[derive(Debug, Clone, PartialEq)]
pub struct Ran {
    pub emissions: Vec<Emission>,
    pub observations: Vec<(&'static str, JsonValue)>,
}

/// Why a run produced no observations.
#[derive(Debug)]
pub enum Failure {
    Parallax(parallax::Error),
    Case(Unassembled),
}

impl From<parallax::Error> for Failure {
    fn from(error: parallax::Error) -> Self {
        Self::Parallax(error)
    }
}

impl parallax::TransactionError for Failure {
    fn parallax_error(&self) -> Option<&parallax::Error> {
        match self {
            Self::Parallax(error) => Some(error),
            Self::Case(_) => None,
        }
    }
}

impl From<Unassembled> for Failure {
    fn from(message: Unassembled) -> Self {
        Self::Case(message)
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Parallax(error) => write!(formatter, "{} ({})", error, error.code()),
            Self::Case(message) => formatter.write_str(message),
        }
    }
}

/// What a lane's statements reach.
pub(super) enum Store {
    /// A provisioned database, read back over its control connection.
    Live(Box<TestDatabase>),
    /// The stand-in, which executes nothing.
    Offline(Arc<Standin>),
}

/// Connects another root over the case's store, observed into its ledger and
/// serving its one model selection.
type Connector = Box<dyn Fn() -> Pin<Box<dyn Future<Output = Result<Database, parallax::Error>>>>>;

/// The model, binding and connected store a modeled case runs through.
pub(super) struct Context<'c> {
    pub(super) case: &'c Case,
    pub(super) model: DomainModel,
    resolved: ResolvedBinding,
    pub(super) store: Store,
    pub(super) ledger: Ledger,
    pub(super) options: Options,
    connector: Connector,
    pub(super) scoped: ScopedDatabase,
    pub(super) clock: ScriptedClock,
}

impl Context<'_> {
    /// A scope over a root of its own, which holds no key another root
    /// reserved, taking the options the case requests.
    pub(super) async fn own_scope(&self) -> Result<ScopedDatabase, Failure> {
        let database = (self.connector)().await?;
        Ok(self.options.scope(database))
    }

    /// Before a lane's read of `entity`'s objects keyed `keys`, has the
    /// stand-in answer it with the rows it holds; a database needs no
    /// telling.
    pub(super) fn expect_read(
        &self,
        entity: EntityMetadata<'_>,
        key: &str,
        keys: &[parallax::Value],
    ) {
        if let Store::Offline(standin) = &self.store {
            standin.answer(entity, key, keys);
        }
    }

    /// Before a lane's read, has the stand-in answer it with `rows`, each
    /// in the order its entity declares its attributes.
    pub(super) fn answer(&self, rows: Vec<Vec<wire::Cell>>) {
        if let Store::Offline(standin) = &self.store {
            standin.queue(rows);
        }
    }

    /// After a committed write, has the stand-in hold what it wrote, as a
    /// fixture would state it.
    pub(super) fn wrote(&self, write: &writes::Write) -> Result<(), Unassembled> {
        if let Store::Offline(standin) = &self.store {
            let row = fixtures::row(self.entity(&write.entity)?, &write.authored)?;
            let (entity, key, rows) = (&write.entity, &write.key, std::slice::from_ref(&row));
            match write.mutation {
                writes::Mutation::Insert => standin.insert(entity, rows.iter().cloned()),
                writes::Mutation::Amend | writes::Mutation::Replace => {
                    standin.amend(entity, key, rows);
                }
                writes::Mutation::Delete | writes::Mutation::Terminate => {
                    standin.delete(entity, key, rows);
                }
            }
        }
        Ok(())
    }

    /// Whether the lane's statements reach no database.
    pub(super) fn offline(&self) -> bool {
        matches!(self.store, Store::Offline(_))
    }

    pub(super) fn entity(&self, name: &str) -> Result<EntityMetadata<'_>, Unassembled> {
        corpus::entity(&self.model, name)
    }

    /// The concretes of `entity` an Object Query document `query` over it
    /// selects, in canonical order: every one, or those its `narrowTo`
    /// keeps.
    pub(super) fn selected<'m>(
        &self,
        entity: EntityMetadata<'m>,
        query: Option<&JsonValue>,
    ) -> Result<Vec<EntityMetadata<'m>>, Unassembled> {
        let narrowed = match query.and_then(|query| match query {
            JsonValue::Mapping(query) => query.get("narrowTo"),
            _ => None,
        }) {
            None => None,
            Some(JsonValue::Sequence(spelled)) => Some(
                spelled
                    .iter()
                    .map(|spelled| match spelled {
                        JsonValue::String(spelled) => self.entity(spelled),
                        _ => Err("a narrowTo entry is not an entity name".to_owned()),
                    })
                    .collect::<Result<Vec<_>, _>>()?,
            ),
            Some(_) => return Err("narrowTo is not a list".to_owned()),
        };
        Ok(entity
            .concretes()
            .filter(|concrete| {
                narrowed.as_ref().is_none_or(|narrowed| {
                    narrowed.iter().any(|alternative| {
                        alternative
                            .concretes()
                            .any(|selected| selected.id() == concrete.id())
                    })
                })
            })
            .collect())
    }

    /// The tables `then.tableState` states, read back over the control
    /// connection.
    pub(super) async fn table_state(&self) -> Result<Option<JsonValue>, Unassembled> {
        match &self.store {
            Store::Live(database) => {
                table_state(self.case, &self.model, &self.resolved, database).await
            }
            Store::Offline(_) => Ok(None),
        }
    }
}

/// The tables `case`'s `then.tableState` states, each read back in full
/// over `database`'s control connection, keyed by qualifier and table name.
async fn table_state(
    case: &Case,
    model: &DomainModel,
    resolved: &ResolvedBinding,
    database: &TestDatabase,
) -> Result<Option<JsonValue>, Unassembled> {
    let Some(JsonValue::Mapping(stated)) = case.then().get("tableState") else {
        return Ok(None);
    };
    let quote = |identifier: &str| parallax_postgres::DIALECT.quote(identifier).into_owned();
    let mut schemas = Vec::new();
    for (schema, tables) in stated.iter() {
        let JsonValue::Mapping(tables) = tables else {
            return Err(format!("the table state of {schema} is not a mapping"));
        };
        let mut read = Vec::new();
        for (table, _) in tables.iter() {
            let reference = format!("{}.{}", quote(schema), quote(table));
            let owner = model
                .entities()
                .find(|entity| {
                    resolved
                        .table(*entity)
                        .is_some_and(|resolved| resolved.sql_reference() == reference)
                })
                .ok_or_else(|| format!("the binding places no table at {reference}"))?;
            let rows = table_rows(database, owner, &reference).await?;
            read.push((table.to_owned(), JsonValue::Sequence(rows)));
        }
        schemas.push((schema.to_owned(), object(read)));
    }
    Ok(Some(object(schemas)))
}

/// The query an authored Object Query document spells, read by the
/// production reader, and the target it names.
pub(super) fn query(document: &JsonValue) -> Result<(String, WireQuery), Unassembled> {
    let target = match document {
        JsonValue::Mapping(fields) => match fields.get("target") {
            Some(JsonValue::String(target)) => target.clone(),
            _ => return Err("an objectQuery names no target".to_owned()),
        },
        _ => return Err("an objectQuery is not a mapping".to_owned()),
    };
    let query = from_value::<WireQuery>(document)
        .map_err(|error| format!("the objectQuery is no Object Query: {error}"))?;
    Ok((target, query))
}

/// Every row of the table at `reference`, which `owner` owns, read back over
/// the control connection and keyed by each of its columns, a structured
/// column's by the JSON its document holds.
async fn table_rows(
    database: &TestDatabase,
    owner: EntityMetadata<'_>,
    reference: &str,
) -> Result<Vec<JsonValue>, Unassembled> {
    let table = owner
        .owned_table()
        .ok_or_else(|| format!("{} owns no table", owner.identity()))?;
    let quote = |column: &str| parallax_postgres::DIALECT.quote(column).into_owned();
    let select = format!(
        "select {} from {reference}",
        table
            .columns()
            .iter()
            .map(|column| match column.data_type() {
                ColumnType::Scalar { neutral_type, .. } => {
                    wire::stored_text(neutral_type, &quote(column.name()))
                }
                ColumnType::Document => format!("{}::text", quote(column.name())),
            })
            .collect::<Vec<_>>()
            .join(", ")
    );
    let cell = |column: &Column, text: Option<String>| {
        let read = match column.data_type() {
            ColumnType::Scalar { neutral_type, .. } => wire::stored(neutral_type, text.as_deref()),
            ColumnType::Document => text
                .as_deref()
                .map_or(Some(JsonValue::Null), |text| parse_json(text).ok()),
        };
        read.map(|literal| (column.name().to_owned(), literal))
            .ok_or_else(|| format!("{reference}.{} holds an unreadable value", column.name()))
    };
    database
        .query(&select)
        .await
        .into_iter()
        .map(|cells| {
            table
                .columns()
                .iter()
                .zip(cells)
                .map(|(column, text)| cell(column, text))
                .collect::<Result<Vec<_>, _>>()
                .map(object)
        })
        .collect()
}

/// Runs the modeled case `case` on a database `provisioner` makes on
/// `pg-full`'s server.
///
/// # Errors
///
/// The case cannot be assembled, or a call fails where the case states no
/// failure.
///
/// # Panics
///
/// Within an asynchronous execution context, since it blocks on a runtime of
/// its own.
pub fn run(root: &Path, case: &Case, provisioner: &Provisioner) -> Result<Ran, Failure> {
    drive(async {
        let (database, model, binding, resolved) = provisioned(root, case, provisioner).await?;
        if case.shape == "error" {
            return sessions::trigger(case, &database).await;
        }
        let adapter = PostgresAdapter::builder(database.endpoint()).build();
        let context = connect(
            case,
            model,
            binding,
            resolved,
            Store::Live(Box::new(database)),
            adapter,
        )
        .await?;
        lane(&context).await
    })
}

/// Replays the `when.concurrency` choreography of `case` on sessions of a
/// database `provisioner` makes on `pg-full`'s server, each held at the
/// isolation level the case resolves, then reads back the tables it states.
///
/// # Errors
///
/// The case cannot be assembled or its choreography cannot be read.
///
/// # Panics
///
/// Within an asynchronous execution context, since it blocks on a runtime of
/// its own.
pub fn replay(root: &Path, case: &Case, provisioner: &Provisioner) -> Result<Ran, Failure> {
    drive(async {
        let (database, model, _, resolved) = provisioned(root, case, provisioner).await?;
        let isolation = Options::of(case)?.resolved().isolation();
        let mut ran = sessions::replay(case, &database, isolation).await?;
        if let Some(state) = table_state(case, &model, &resolved, &database).await? {
            ran.observations.push(("tableState", state));
        }
        Ok(ran)
    })
}

/// A database `provisioner` makes on `pg-full`'s server, holding the tables
/// the case's binding places its setup model in and the rows it starts
/// from, and the model, binding and placement the case reads through.
async fn provisioned(
    root: &Path,
    case: &Case,
    provisioner: &Provisioner,
) -> Result<(TestDatabase, DomainModel, PostgresBinding, ResolvedBinding), Failure> {
    let database = provisioner.provision(&PINNED_POSTGRES).await;
    let placement = placed(root, case)?;
    let setup = setup(root, case, &placement)?;
    let (model, binding, resolved) = placement;
    database.create_tables(&setup.model, binding.clone()).await;
    if loads_fixtures(case) {
        let fixtures = corpus::fixtures(root, &setup.path)?;
        fixtures::seed(&database, &setup.model, &setup.resolved, &fixtures).await?;
    }
    if let Some(entries) = case.given().get("corrupt") {
        fixtures::corrupt(&database, (&setup.model, &setup.resolved), entries).await?;
    }
    Ok((database, model, binding, resolved))
}

/// What a case's database is provisioned from: its setup model, that
/// model's placement by the case's binding, and the path naming the model
/// and its fixtures.
struct Setup {
    model: DomainModel,
    resolved: ResolvedBinding,
    path: String,
}

/// The setup of `case`, whose reading model, binding and placement are
/// `placement`: the model `given.provisioningModel` names, else the reading
/// model (`m-case-format` *Provisioning through another model*).
fn setup(
    root: &Path,
    case: &Case,
    (model, binding, resolved): &(DomainModel, PostgresBinding, ResolvedBinding),
) -> Result<Setup, Unassembled> {
    let Some(provisioning) = case.given().get("provisioningModel") else {
        return Ok(Setup {
            model: model.clone(),
            resolved: resolved.clone(),
            path: case.model().unwrap_or_default().to_owned(),
        });
    };
    let JsonValue::String(path) = provisioning else {
        return Err("given.provisioningModel is not a path".to_owned());
    };
    let model = corpus::model(root, path)?;
    let resolved = parallax_core::resolve(&Binding::from(binding.clone()), &model)
        .map_err(|refusal| format!("the case binding does not place the setup model: {refusal}"))?;
    Ok(Setup {
        model,
        resolved,
        path: path.clone(),
    })
}

/// Compiles the modeled case `case`: the statements the shipped API
/// presents to the stand-in, which executes none of them.
///
/// # Errors
///
/// The case cannot be assembled, or the API refuses it.
///
/// # Panics
///
/// Within an asynchronous execution context, since it blocks on a runtime of
/// its own.
pub fn compile(root: &Path, case: &Case) -> Result<Vec<Emission>, Failure> {
    drive(async {
        if case.shape == "error" {
            return Ok(sessions::trigger_emissions(&sessions::trigger_statements(
                case,
            )?));
        }
        let context = offline(root, case).await?;
        lane(&context).await.map(|ran| ran.emissions)
    })
}

/// The code of the refusal the shipped API answers the rejected write
/// `write` with, through a port that fails every statement: a refusal
/// counts only when it comes before any SQL.
///
/// # Errors
///
/// The write is admitted, refused after a statement, or cannot be read.
///
/// # Panics
///
/// Within an asynchronous execution context, since it blocks on a runtime of
/// its own.
pub fn rejected_write(
    root: &Path,
    case: &Case,
    write: &JsonValue,
) -> Result<&'static str, Failure> {
    drive(async {
        let context = refusing(root, case).await?;
        let refused = writes::rejected(&context, write).await;
        match (refused, context.ledger.mark()) {
            (Err(Failure::Parallax(error)), 0) => Ok(error.code()),
            (Err(failure @ Failure::Case(_)), _) => Err(failure),
            (_, calls) => Err(Failure::Case(format!(
                "the write was admitted and presented {calls} statement(s)"
            ))),
        }
    })
}

/// The code of the refusal the shipped API answers the rejected query
/// `document` with, through a port that fails every statement: a refusal
/// counts only when it comes before any SQL.
///
/// # Errors
///
/// The query is admitted, refused after a statement, or cannot be read.
///
/// # Panics
///
/// Within an asynchronous execution context, since it blocks on a runtime of
/// its own.
pub fn rejected_query(
    root: &Path,
    case: &Case,
    document: &JsonValue,
) -> Result<&'static str, Failure> {
    drive(async {
        let (_, query) = query(document)?;
        let context = refusing(root, case).await?;
        let found = context.scoped.find(query).await;
        match (found, context.ledger.mark()) {
            (Err(error), 0) => Ok(error.code()),
            (_, calls) => Err(Failure::Case(format!(
                "the query was admitted and presented {calls} statement(s)"
            ))),
        }
    })
}

/// The case connected to a port that fails every statement, holding no
/// rows.
pub(super) async fn refusing<'c>(root: &Path, case: &'c Case) -> Result<Context<'c>, Failure> {
    let (model, binding, resolved) = placed(root, case)?;
    connect(
        case,
        model,
        binding,
        resolved,
        Store::Offline(Arc::default()),
        OfflineAdapter(RefusingConnection),
    )
    .await
}

/// Runs `work` to completion on a runtime of its own, whose tasks may hold
/// a transaction future that is not `Send`.
pub(super) fn drive<T>(work: impl Future<Output = Result<T, Failure>>) -> Result<T, Failure> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|error| Failure::Case(format!("no runtime for the run: {error}")))?;
    runtime.block_on(tokio::task::LocalSet::new().run_until(work))
}

/// The case's model, the binding placing it and that placement.
fn placed(
    root: &Path,
    case: &Case,
) -> Result<(DomainModel, PostgresBinding, ResolvedBinding), Unassembled> {
    let model = corpus::model(
        root,
        case.model()
            .ok_or_else(|| "the case names no model".to_owned())?,
    )?;
    let binding = corpus::binding(&match case.binding() {
        Some(binding) => binding.clone(),
        None => corpus::default_binding(root)?,
    })?;
    let resolved = parallax_core::resolve(&Binding::from(binding.clone()), &model)
        .map_err(|refusal| format!("the case binding does not place the model: {refusal}"))?;
    Ok((model, binding, resolved))
}

/// Whether the case starts from its model's fixtures: a write sequence or an
/// error case only when it says so, and every other shape always.
fn loads_fixtures(case: &Case) -> bool {
    !matches!(case.shape.as_str(), "writeSequence" | "error")
        || matches!(case.given().get("fixtures"), Some(JsonValue::Bool(true)))
}

/// The case connected to the stand-in, which holds its starting rows.
pub(super) async fn offline<'c>(root: &Path, case: &'c Case) -> Result<Context<'c>, Failure> {
    let placement = placed(root, case)?;
    let setup = setup(root, case, &placement)?;
    let (model, binding, resolved) = placement;
    let standin = Arc::new(Standin::default());
    if loads_fixtures(case) {
        for (name, rows) in corpus::fixtures(root, &setup.path)?.iter() {
            let entity = corpus::entity(&setup.model, name)?;
            let rows = match rows {
                JsonValue::Sequence(rows) => rows
                    .iter()
                    .map(|row| match row {
                        JsonValue::Mapping(row) => fixtures::row(entity, row),
                        _ => Err(format!("a fixture row of {name} is not a mapping")),
                    })
                    .collect::<Result<Vec<_>, _>>()?,
                _ => {
                    return Err(Failure::Case(format!(
                        "the fixtures of {name} are not a list"
                    )));
                }
            };
            standin.insert(name, rows);
        }
    }
    let adapter = OfflineAdapter(StandinConnection(Arc::clone(&standin)));
    connect(
        case,
        model,
        binding,
        resolved,
        Store::Offline(standin),
        adapter,
    )
    .await
}

async fn connect<A: DatabaseAdapter + Clone + 'static>(
    case: &Case,
    model: DomainModel,
    binding: PostgresBinding,
    resolved: ResolvedBinding,
    store: Store,
    adapter: A,
) -> Result<Context<'_>, Failure> {
    let ledger = Ledger::default();
    let options = Options::of(case)?;
    let edition = corpus::stem(case.model().unwrap_or_default());
    let serving_model = ServingModel::new(prepare_model(model.clone(), binding, &edition)?);
    let provided = ledger.clone();
    let clock = ScriptedClock::default();
    let read = clock.clone();
    let connector: Connector = Box::new(move || {
        let read = read.clone();
        Database::connect_serving_model(adapter.clone(), &serving_model)
            .clock(move || read.now())
            .add_lifecycle_provider(provided.provider())
            .into_future()
    });
    let scoped = options.scope(connector().await?);
    Ok(Context {
        case,
        model,
        resolved,
        store,
        ledger,
        options,
        connector,
        scoped,
        clock,
    })
}

/// Runs the case on the lane of its shape, and observes the lifecycle it
/// delivered where the case states one.
pub(super) async fn lane(context: &Context<'_>) -> Result<Ran, Failure> {
    let mut ran = match context.case.shape.as_str() {
        "read" => reads::read(context).await?,
        "writeSequence" => writes::sequence(context).await?,
        "scenario" => scenario::run(context).await?,
        "conflict" => conflict::run(context).await?,
        shape => return Err(Failure::Case(format!("Rust runs no {shape} case"))),
    };
    if context.case.then().get("executionLifecycle").is_some() {
        let observed = context.ledger.observation(&ran.emissions)?;
        ran.observations.push(("executionLifecycle", observed));
    }
    Ok(ran)
}

/// Whether `relationship` reaches many entities from one.
pub(super) fn reaches_many(relationship: RelationshipMetadata<'_>) -> bool {
    match relationship.kind() {
        RelationshipKind::Defining { cardinality, .. } => cardinality == Cardinality::OneToMany,
        RelationshipKind::Reverse { reverse_of } => matches!(
            reverse_of.kind(),
            RelationshipKind::Defining {
                cardinality: Cardinality::ManyToOne,
                ..
            }
        ),
    }
}

pub(super) fn count(counted: impl TryInto<i64>) -> JsonValue {
    JsonValue::Integer(Integer::from(counted.try_into().unwrap_or(i64::MAX)))
}

#[expect(
    clippy::expect_used,
    reason = "every observation object is written with distinct keys"
)]
pub(super) fn object<K: Into<String>>(
    entries: impl IntoIterator<Item = (K, JsonValue)>,
) -> JsonValue {
    JsonValue::Mapping(
        Mapping::from_entries(entries.into_iter().map(|(key, value)| (key.into(), value)))
            .expect("observation keys are distinct"),
    )
}

/// The concrete entity of a root's Wire value `fields` under `target`: the
/// one its `_type` names, or the target itself outside a family.
pub(super) fn concrete_of<'m>(
    target: EntityMetadata<'m>,
    fields: &Mapping,
) -> Result<EntityMetadata<'m>, String> {
    let Some(JsonValue::String(named)) = fields.get(WIRE_TYPE_KEY) else {
        return Ok(target);
    };
    let named = Value::String(named.clone());
    target
        .concretes()
        .find(|concrete| concrete.wire_type() == Some(&named))
        .ok_or_else(|| format!("{} selects no concrete {named:?}", target.identity()))
}
