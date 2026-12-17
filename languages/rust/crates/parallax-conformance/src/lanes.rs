//! A modeled case driven through the shipped Wire API and observed at the
//! port: on a database the fixture crate provisions for `run`, on the
//! stand-in for `compile`, and on a port that fails every statement for the
//! run of a rejected write or query.

mod clock;
mod conflict;
mod given;
mod options;
mod reads;
mod recording;
mod scenario;
mod sessions;
mod standin;
mod writes;

use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;

use parallax::{
    Cardinality, ColumnTier, Database, DomainModel, EntityMetadata, InheritanceMetadata, Readable,
    RelationshipKind, RelationshipMetadata, ScopedDatabase, Value, WireQuery,
};
use parallax_core::{Bind, Binding, DatabaseAdapter, ResolvedBinding, WIRE_TYPE_KEY};
use parallax_fixture_db::{PINNED_POSTGRES, Provisioner, TestDatabase};
use parallax_postgres::{PostgresAdapter, PostgresBinding};
use parallax_yaml_json::{Integer, JsonValue, Mapping, from_value, parse_json};

use crate::case::Case;
use crate::corpus::{self, Unassembled};
use crate::wire;
use clock::ScriptedClock;
use options::Options;
#[cfg(test)]
pub(crate) use reads::{Delivery, MilestonePin, milestone_graphs, window};
use recording::{Call, Ledger, Purpose, Recording};
use standin::{Refusing, Row, Standin, StandinAdapter};

/// One statement the run presented to the database, under the case pointer
/// of the step that presented it, and what it served where that was other
/// than its step's own read or write.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Emission {
    pub(crate) pointer: String,
    pub(crate) purpose: Option<&'static str>,
    pub(crate) sql: String,
    pub(crate) binds: Vec<JsonValue>,
}

impl Emission {
    fn of(pointer: impl Into<String>, call: &Call) -> Self {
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
/// object its envelope reports.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Ran {
    pub(crate) emissions: Vec<Emission>,
    pub(crate) observations: Vec<(&'static str, JsonValue)>,
}

/// Why a run produced no observations.
#[derive(Debug)]
pub(crate) enum Failure {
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
enum Store {
    /// A provisioned database, read back over its control connection.
    Live(Box<TestDatabase>),
    /// The stand-in, which executes nothing.
    Offline(Arc<Standin>),
}

/// Connects another root over the case's recorded store.
type Connector = Box<dyn Fn() -> Pin<Box<dyn Future<Output = Result<Database, parallax::Error>>>>>;

/// The model, binding and connected store a modeled case runs through.
pub(crate) struct Context<'c> {
    case: &'c Case,
    model: DomainModel,
    resolved: ResolvedBinding,
    store: Store,
    ledger: Arc<Ledger>,
    options: Options,
    connector: Connector,
    scoped: ScopedDatabase,
    clock: ScriptedClock,
}

impl Context<'_> {
    /// A scope over a root of its own, which holds no key another root
    /// reserved, taking the options the case requests.
    async fn own_scope(&self) -> Result<ScopedDatabase, Failure> {
        let database = (self.connector)().await?;
        Ok(self.options.scope(database))
    }

    /// Before a lane's read of `entity`'s objects keyed `keys`, has the
    /// stand-in answer it with the rows it holds; a database needs no
    /// telling.
    fn expect_read(&self, entity: EntityMetadata<'_>, key: &str, keys: &[parallax::Value]) {
        if let Store::Offline(standin) = &self.store {
            standin.answer(entity, key, keys);
        }
    }

    /// Before a lane's read, has the stand-in answer it with `rows`, each
    /// in the order its entity declares its attributes.
    fn answer(&self, rows: Vec<Vec<wire::Cell>>) {
        if let Store::Offline(standin) = &self.store {
            standin.queue(rows);
        }
    }

    /// After a committed write, has the stand-in hold what it wrote.
    fn wrote(&self, write: &writes::Write) {
        if let Store::Offline(standin) = &self.store {
            let row: Row = write
                .row
                .iter()
                .map(|(name, value)| (name.clone(), wire::Cell::Value(value.clone())))
                .collect();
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
    }

    /// Whether the lane's statements reach no database.
    fn offline(&self) -> bool {
        matches!(self.store, Store::Offline(_))
    }

    fn entity(&self, name: &str) -> Result<EntityMetadata<'_>, Unassembled> {
        corpus::entity(&self.model, name)
    }

    /// The concretes of `entity` an Object Query document `query` over it
    /// selects, in canonical order: every one, or those its `narrowTo`
    /// keeps.
    fn selected<'m>(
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
    async fn table_state(&self) -> Result<Option<JsonValue>, Unassembled> {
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
fn query(document: &JsonValue) -> Result<(String, WireQuery), Unassembled> {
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
/// the control connection and keyed by each of its columns.
async fn table_rows(
    database: &TestDatabase,
    owner: EntityMetadata<'_>,
    reference: &str,
) -> Result<Vec<JsonValue>, Unassembled> {
    let table = owner
        .owned_table()
        .ok_or_else(|| format!("{} owns no table", owner.identity()))?;
    let columns: Vec<(String, parallax::NeutralType)> = table
        .columns()
        .iter()
        .map(|column| match column.data_type() {
            parallax::ColumnType::Scalar { neutral_type, .. } => {
                Ok((column.name().to_owned(), neutral_type))
            }
            parallax::ColumnType::Document => Err(format!(
                "{reference}.{} holds a document, which no table state reads",
                column.name()
            )),
        })
        .collect::<Result<_, _>>()?;
    let select = format!(
        "select {} from {reference}",
        columns
            .iter()
            .map(|(column, declared)| {
                wire::stored_text(*declared, &parallax_postgres::DIALECT.quote(column))
            })
            .collect::<Vec<_>>()
            .join(", ")
    );
    let cell = |(column, declared): &(String, parallax::NeutralType), text: Option<String>| {
        wire::stored(*declared, text.as_deref())
            .map(|literal| (column.clone(), literal))
            .ok_or_else(|| format!("{reference}.{column} holds an unreadable value"))
    };
    database
        .query(&select)
        .await
        .into_iter()
        .map(|cells| {
            columns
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
pub(crate) fn run(root: &Path, case: &Case, provisioner: &Provisioner) -> Result<Ran, Failure> {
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
pub(crate) fn replay(root: &Path, case: &Case, provisioner: &Provisioner) -> Result<Ran, Failure> {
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
        seed(&database, &setup.model, &setup.resolved, &fixtures).await?;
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
pub(crate) fn compile(root: &Path, case: &Case) -> Result<Vec<Emission>, Failure> {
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
pub(crate) fn rejected_write(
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
pub(crate) fn rejected_query(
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
async fn refusing<'c>(root: &Path, case: &'c Case) -> Result<Context<'c>, Failure> {
    let (model, binding, resolved) = placed(root, case)?;
    connect(
        case,
        model,
        binding,
        resolved,
        Store::Offline(Arc::default()),
        Refusing,
    )
    .await
}

/// Runs `work` to completion on a runtime of its own, whose tasks may hold
/// a transaction future that is not `Send`.
fn drive<T>(work: impl Future<Output = Result<T, Failure>>) -> Result<T, Failure> {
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
async fn offline<'c>(root: &Path, case: &'c Case) -> Result<Context<'c>, Failure> {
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
                        JsonValue::Mapping(row) => writes::values(entity, row).map(named),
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
    let adapter = StandinAdapter(Arc::clone(&standin));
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

/// A row's values keyed by attribute name.
fn named(row: Vec<(parallax::AttributeMetadata<'_>, wire::Cell)>) -> Row {
    row.into_iter()
        .map(|(attribute, value)| (attribute.name().to_owned(), value))
        .collect()
}

async fn connect<A: DatabaseAdapter + 'static>(
    case: &Case,
    model: DomainModel,
    binding: PostgresBinding,
    resolved: ResolvedBinding,
    store: Store,
    adapter: A,
) -> Result<Context<'_>, Failure> {
    let ledger = Arc::new(Ledger::default());
    let options = Options::of(case)?;
    let recording = Recording::new(adapter, Arc::clone(&ledger));
    let connected = model.clone();
    let clock = ScriptedClock::default();
    let read = clock.clone();
    let connector: Connector = Box::new(move || {
        let read = read.clone();
        Box::pin(
            Database::builder(recording.clone(), connected.clone(), binding.clone())
                .clock(move || read.now())
                .connect(),
        )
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

async fn lane(context: &Context<'_>) -> Result<Ran, Failure> {
    match context.case.shape.as_str() {
        "read" => reads::read(context).await,
        "writeSequence" => writes::sequence(context).await,
        "scenario" => scenario::run(context).await,
        "conflict" => conflict::run(context).await,
        shape => Err(Failure::Case(format!("Rust runs no {shape} case"))),
    }
}

/// Whether `relationship` reaches many entities from one.
fn reaches_many(relationship: RelationshipMetadata<'_>) -> bool {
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

/// Loads `fixtures` over the control connection: each row's cells resolved
/// through its entity's attributes and inserted, in table order, into the
/// table the binding places its entity's rows in, a shared table's tag
/// column holding the entity's tag.
async fn seed(
    database: &TestDatabase,
    model: &DomainModel,
    resolved: &ResolvedBinding,
    fixtures: &Mapping,
) -> Result<(), Unassembled> {
    let quote = |identifier: &str| parallax_postgres::DIALECT.quote(identifier).into_owned();
    for (name, rows) in fixtures.iter() {
        let entity = corpus::entity(model, name)?;
        let mapping = entity
            .mapping()
            .ok_or_else(|| format!("{name} stores no rows a fixture could load"))?;
        let table = resolved
            .table(model.entity_by_id(mapping.table().mapping_owner()))
            .ok_or_else(|| format!("{name} owns no table its rows could load into"))?;
        let tag = match entity.inheritance() {
            Some(InheritanceMetadata::ConcreteSubtype {
                tag_value: Some(tag),
                ..
            }) => mapping
                .table()
                .columns()
                .iter()
                .find(|column| column.tier() == ColumnTier::Discriminator)
                .map(|column| {
                    (
                        quote(column.name()),
                        sql_literal(&wire::Cell::Value(parallax::Value::from(tag))),
                    )
                }),
            _ => None,
        };
        let JsonValue::Sequence(rows) = rows else {
            return Err(format!("the fixtures of {name} are not a list"));
        };
        for row in rows {
            let JsonValue::Mapping(row) = row else {
                return Err(format!("a fixture row of {name} is not a mapping"));
            };
            let cells = writes::values(entity, row)?
                .into_iter()
                .map(|(attribute, cell)| (quote(attribute.column()), sql_literal(&cell)))
                .chain(tag.clone());
            let (columns, values): (Vec<String>, Vec<String>) = cells.unzip();
            database
                .query(&format!(
                    "insert into {} ({}) values ({})",
                    table.sql_reference(),
                    columns.join(", "),
                    values.join(", ")
                ))
                .await;
        }
    }
    Ok(())
}

/// `cell` as a SQL literal the server reads into the column it is
/// inserted into, an open axis end as `'infinity'`.
fn sql_literal(cell: &wire::Cell) -> String {
    match cell.literal() {
        JsonValue::Null => "null".to_owned(),
        JsonValue::Bool(boolean) => boolean.to_string(),
        JsonValue::Integer(integer) => integer.to_string(),
        JsonValue::Float(float) => float.to_string(),
        JsonValue::String(text) => match cell {
            wire::Cell::Value(parallax::Value::Bytes(_)) => format!("'\\x{text}'"),
            _ => format!("'{}'", text.replace('\'', "''")),
        },
        JsonValue::Sequence(_) | JsonValue::Mapping(_) => unreachable!(),
    }
}

fn count(calls: usize) -> JsonValue {
    JsonValue::Integer(Integer::from(i64::try_from(calls).unwrap_or(i64::MAX)))
}

#[expect(
    clippy::expect_used,
    reason = "every observation object is written with distinct keys"
)]
fn object<K: Into<String>>(entries: impl IntoIterator<Item = (K, JsonValue)>) -> JsonValue {
    JsonValue::Mapping(
        Mapping::from_entries(entries.into_iter().map(|(key, value)| (key.into(), value)))
            .expect("observation keys are distinct"),
    )
}

/// The concrete entity of a root's Wire value `fields` under `target`: the
/// one its `_type` names, or the target itself outside a family.
fn concrete_of<'m>(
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
