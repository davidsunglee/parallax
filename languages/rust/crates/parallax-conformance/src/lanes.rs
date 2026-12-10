//! A modeled case driven through the shipped Wire API and observed at the
//! port: on a database the fixture crate provisions for `run`, and on the
//! stand-in for `compile` and for the run of a rejected write.

mod recording;
mod scenario;
mod standin;
mod writes;

use std::num::NonZeroUsize;
use std::path::Path;
use std::sync::Arc;

use parallax::{
    Database, DomainModel, EntityMetadata, Node, Readable, ScopedDatabase, Wire, WireQuery,
};
use parallax_core::{
    Bind, Binding, Category, DatabaseAdapter, PortError, ResolvedBinding, Statement,
};
use parallax_fixture_db::{PINNED_POSTGRES, Provisioner, TestDatabase};
use parallax_postgres::{PostgresAdapter, PostgresBinding};
use parallax_yaml_json::{Integer, JsonValue, Mapping, from_value, to_value};

use crate::case::Case;
use crate::corpus::{self, Unassembled};
use crate::wire;
use recording::{Ledger, Recording};
use standin::{Refusing, Row, Standin, StandinAdapter};

/// One statement the run presented to the database, under the case pointer
/// of the step that presented it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Emission {
    pub(crate) pointer: String,
    pub(crate) sql: String,
    pub(crate) binds: Vec<JsonValue>,
}

impl Emission {
    fn of(pointer: impl Into<String>, statement: &Statement) -> Self {
        Self {
            pointer: pointer.into(),
            sql: statement.sql().to_string(),
            binds: statement
                .binds()
                .iter()
                .map(|bind| match bind {
                    Bind::Scalar(value) => wire::literal(value),
                    Bind::Array(_, values) => {
                        JsonValue::Sequence(values.iter().map(wire::literal).collect())
                    }
                })
                .collect(),
        }
    }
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

/// The model, binding and connected store a modeled case runs through.
pub(crate) struct Context<'c> {
    case: &'c Case,
    model: DomainModel,
    resolved: ResolvedBinding,
    store: Store,
    ledger: Arc<Ledger>,
    scoped: ScopedDatabase,
}

impl Context<'_> {
    /// Before a lane's read of `entity`'s objects keyed `keys`, has the
    /// stand-in answer it with the rows it holds; a database needs no
    /// telling.
    fn expect_read(&self, entity: EntityMetadata<'_>, key: &str, keys: &[parallax::Value]) {
        if let Store::Offline(standin) = &self.store {
            standin.answer(entity, key, keys);
        }
    }

    /// After a committed write, has the stand-in hold what it wrote.
    fn wrote(&self, mutation: writes::Mutation, entity: &str, key: &str, rows: &[Row]) {
        if let Store::Offline(standin) = &self.store {
            match mutation {
                writes::Mutation::Insert => standin.insert(entity, rows.iter().cloned()),
                writes::Mutation::Amend => standin.amend(entity, key, rows),
                writes::Mutation::Delete => standin.delete(entity, key, rows),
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

    /// What a read published of the roots `roots`, in the shape the case
    /// states it: the graph of each root's Wire value under the queried
    /// entity's local name where the case states a graph, else its rows.
    fn published(
        &self,
        target: &str,
        roots: impl Iterator<Item = Node<Wire>>,
    ) -> Result<(&'static str, JsonValue), Unassembled> {
        if self.case.then().get("graph").is_none() {
            return Ok(("rows", self.rows(target, roots)?));
        }
        Ok(("graph", self.graph(target, roots)?))
    }

    /// The graph of the roots `roots`: each root's Wire value, under the
    /// local name of the queried entity.
    fn graph(
        &self,
        target: &str,
        roots: impl Iterator<Item = Node<Wire>>,
    ) -> Result<JsonValue, Unassembled> {
        let roots = roots
            .map(|node| to_value(&node.to_wire()).map_err(|error| error.to_string()))
            .collect::<Result<_, _>>()?;
        let name = self.entity(target)?.identity().name().to_owned();
        Ok(object(vec![(name, JsonValue::Sequence(roots))]))
    }

    /// The rows of the roots `roots`, each node's Wire value keyed by its
    /// attributes' columns, the shape a case states rows in; what a root's
    /// included relationships reach is no part of its row.
    fn rows(
        &self,
        target: &str,
        roots: impl Iterator<Item = Node<Wire>>,
    ) -> Result<JsonValue, Unassembled> {
        let entity = self.entity(target)?;
        let rows = roots
            .map(|node| {
                let JsonValue::Mapping(members) =
                    to_value(&node.to_wire()).map_err(|error| error.to_string())?
                else {
                    return Err("a Wire value is not a mapping".to_owned());
                };
                members
                    .iter()
                    .filter(|(name, _)| entity.relationship(name).is_none())
                    .map(|(name, literal)| {
                        entity
                            .attribute(name)
                            .map(|attribute| (attribute.column().to_owned(), literal.clone()))
                            .ok_or_else(|| format!("{} has no attribute {name}", entity.identity()))
                    })
                    .collect::<Result<Vec<_>, _>>()
                    .map(object)
            })
            .collect::<Result<_, _>>()?;
        Ok(JsonValue::Sequence(rows))
    }

    /// The tables `then.tableState` states, each read back in full over the
    /// control connection, keyed by qualifier and table name.
    async fn table_state(&self) -> Result<Option<JsonValue>, Unassembled> {
        let (Some(JsonValue::Mapping(stated)), Store::Live(database)) =
            (self.case.then().get("tableState"), &self.store)
        else {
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
                let owner = self
                    .model
                    .entities()
                    .find(|entity| {
                        self.resolved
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
/// the control connection and keyed by column.
async fn table_rows(
    database: &TestDatabase,
    owner: EntityMetadata<'_>,
    reference: &str,
) -> Result<Vec<JsonValue>, Unassembled> {
    let columns: Vec<(String, parallax::NeutralType)> = owner
        .attributes()
        .map(|attribute| (attribute.column().to_owned(), attribute.neutral_type()))
        .collect();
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
        let database = provisioner.provision(&PINNED_POSTGRES).await;
        let (model, binding, resolved) = placed(root, case)?;
        database.create_tables(&model, binding.clone()).await;
        if loads_fixtures(case) {
            seed(&database, &model, &resolved, &fixtures(root, case)?).await?;
        }
        if case.shape == "error" {
            return trigger(case, &database).await;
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

/// Compiles the modeled case `case`: the statements the shipped API
/// presents to the stand-in, which executes none of them.
pub(crate) fn compile(root: &Path, case: &Case) -> Result<Vec<Emission>, Failure> {
    drive(async {
        if case.shape == "error" {
            return Ok(trigger_emissions(&trigger_statements(case)?));
        }
        let context = offline(root, case).await?;
        lane(&context).await.map(|ran| ran.emissions)
    })
}

/// The code of the refusal the shipped API answers the rejected write
/// `write` with, through the stand-in.
pub(crate) fn rejected_write(
    root: &Path,
    case: &Case,
    write: &JsonValue,
) -> Result<&'static str, Failure> {
    drive(async {
        let context = offline(root, case).await?;
        match writes::rejected(&context, write).await {
            Err(Failure::Parallax(error)) => Ok(error.code()),
            Err(failure) => Err(failure),
            Ok(()) => Err(Failure::Case("the write was admitted".to_owned())),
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
        let (model, binding, resolved) = placed(root, case)?;
        let context = connect(
            case,
            model,
            binding,
            resolved,
            Store::Offline(Arc::default()),
            Refusing,
        )
        .await?;
        let found = context.scoped.find(query).await;
        match (found, context.ledger.mark()) {
            (Err(error), 0) => Ok(error.code()),
            (_, calls) => Err(Failure::Case(format!(
                "the query was admitted and presented {calls} statement(s)"
            ))),
        }
    })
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

fn fixtures(root: &Path, case: &Case) -> Result<Mapping, Unassembled> {
    corpus::fixtures(root, case.model().unwrap_or_default())
}

/// The case connected to the stand-in, which holds its starting rows.
async fn offline<'c>(root: &Path, case: &'c Case) -> Result<Context<'c>, Failure> {
    let (model, binding, resolved) = placed(root, case)?;
    let standin = Arc::new(Standin::default());
    if loads_fixtures(case) {
        for (name, rows) in fixtures(root, case)?.iter() {
            let entity = corpus::entity(&model, name)?;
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
fn named(row: Vec<(parallax::AttributeMetadata<'_>, parallax::Value)>) -> Row {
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
    let scoped = Database::connect(
        Recording::new(adapter, Arc::clone(&ledger)),
        model.clone(),
        binding,
    )
    .await?
    .using_database_login();
    Ok(Context {
        case,
        model,
        resolved,
        store,
        ledger,
        scoped,
    })
}

async fn lane(context: &Context<'_>) -> Result<Ran, Failure> {
    match context.case.shape.as_str() {
        "read" => read(context).await,
        "writeSequence" => writes::sequence(context).await,
        "scenario" => scenario::run(context).await,
        shape => Err(Failure::Case(format!("Rust runs no {shape} case"))),
    }
}

/// A read case: one standalone find, the page `when.page` states or the
/// stream `when.stream` states, and the same read of each equivalent
/// encoding the case states, which must present the same statements and
/// publish the same rows or graph. A child level's binds are the keys it
/// gathered, a set whose order is no part of the statement
/// (`m-case-format`), so they compare in any order.
async fn read(context: &Context<'_>) -> Result<Ran, Failure> {
    let when = context.case.when();
    let delivery = match (when.get("page"), when.get("stream")) {
        (None, None) => Delivery::Whole,
        (Some(page), None) => {
            let (size, offset) = window(page)?;
            Delivery::Page { size, offset }
        }
        (None, Some(stream)) => Delivery::Stream(batch_size(stream)?),
        (Some(_), Some(_)) => {
            return Err(Failure::Case(
                "the read states both a page and a stream".to_owned(),
            ));
        }
    };
    let (target, query) = query(
        when.get("objectQuery")
            .ok_or_else(|| "the read names no objectQuery".to_owned())?,
    )?;
    let (emissions, published) = deliver(context, &target, query, delivery).await?;
    let calls = emissions.len();
    let encodings = match when.get("equivalentEncodings") {
        None => &[][..],
        Some(JsonValue::Sequence(encodings)) => encodings,
        Some(_) => {
            return Err(Failure::Case(
                "equivalentEncodings is not a list".to_owned(),
            ));
        }
    };
    let unordered = |emissions: &[Emission]| -> Vec<Emission> {
        emissions
            .iter()
            .enumerate()
            .map(|(index, emission)| Emission {
                binds: emission
                    .binds
                    .iter()
                    .map(|bind| match bind {
                        JsonValue::Sequence(keys) if index > 0 => {
                            let mut keys = keys.clone();
                            keys.sort_by_cached_key(|key| format!("{key:?}"));
                            JsonValue::Sequence(keys)
                        }
                        bind => bind.clone(),
                    })
                    .collect(),
                ..emission.clone()
            })
            .collect()
    };
    for (index, encoding) in encodings.iter().enumerate() {
        let (target, query) = self::query(encoding)?;
        let (presented, publishing) = deliver(context, &target, query, delivery).await?;
        if (unordered(&presented), &publishing) != (unordered(&emissions), &published) {
            return Err(Failure::Case(format!(
                "equivalentEncodings/{index} reads otherwise than the objectQuery"
            )));
        }
    }
    Ok(Ran {
        emissions,
        observations: published
            .into_iter()
            .chain([("databaseCalls", count(calls))])
            .collect(),
    })
}

/// The size and offset of the page `page` states.
pub(crate) fn window(page: &JsonValue) -> Result<(usize, usize), Unassembled> {
    let field = |name| match page {
        JsonValue::Mapping(fields) => match fields.get(name) {
            Some(JsonValue::Integer(integer)) => integer
                .to_string()
                .parse()
                .map_err(|_| format!("the page's {name} is no count")),
            _ => Err(format!("the page states no integer {name}")),
        },
        _ => Err("the page is not a mapping".to_owned()),
    };
    Ok((field("size")?, field("offset")?))
}

/// The page size of the stream `stream` states.
pub(crate) fn batch_size(stream: &JsonValue) -> Result<usize, Unassembled> {
    match stream {
        JsonValue::Mapping(fields) => match fields.get("batchSize") {
            Some(JsonValue::Integer(integer)) => integer
                .to_string()
                .parse()
                .map_err(|_| "the stream's batchSize is no count".to_owned()),
            _ => Err("the stream states no integer batchSize".to_owned()),
        },
        _ => Err("the stream is not a mapping".to_owned()),
    }
}

/// How a read case delivers its roots.
#[derive(Debug, Clone, Copy)]
enum Delivery {
    Whole,
    Page {
        size: usize,
        offset: usize,
    },
    /// A stream of pages of this many roots, drained.
    Stream(usize),
}

/// What one standalone read of `query`, over `target`, presents and
/// publishes: every root it selects, the page `delivery` sizes and offsets,
/// beside whether another root follows that page, or every root a stream
/// of pages of the size it states delivers.
async fn deliver(
    context: &Context<'_>,
    target: &str,
    query: WireQuery,
    delivery: Delivery,
) -> Result<(Vec<Emission>, Vec<(&'static str, JsonValue)>), Failure> {
    let mark = context.ledger.mark();
    let published = match delivery {
        Delivery::Whole => {
            let snapshot = context.scoped.find(query).await?;
            vec![context.published(target, snapshot.iter())?]
        }
        Delivery::Page { size, offset } => {
            let page = context.scoped.page(query, size).offset(offset).await?;
            let has_next = object([("hasNext", JsonValue::Bool(page.has_next()))]);
            vec![context.published(target, page.iter())?, ("page", has_next)]
        }
        Delivery::Stream(size) => {
            let mut stream = context.scoped.stream(query).page_size(size);
            let mut roots = Vec::new();
            while let Some(root) = stream.try_next().await? {
                roots.push(root);
            }
            vec![context.published(target, roots.into_iter())?]
        }
    };
    let emissions = context
        .ledger
        .since(mark)
        .iter()
        .map(|statement| Emission::of("/objectQuery", statement))
        .collect();
    Ok((emissions, published))
}

/// A single-connection error case: its authored trigger run at the shipped
/// port, whose final statement must raise a classified failure.
async fn trigger(case: &Case, database: &TestDatabase) -> Result<Ran, Failure> {
    let statements = trigger_statements(case)?;
    let adapter = PostgresAdapter::builder(database.endpoint()).build();
    let port = adapter
        .open(NonZeroUsize::MIN)
        .await
        .map_err(|error| Failure::Parallax(error.into()))?;
    let connection = port
        .acquire()
        .await
        .map_err(|error| Failure::Parallax(error.into()))?;
    let emissions = trigger_emissions(&statements);
    let last = statements.len() - 1;
    let mut raised = None;
    for (index, statement) in statements.iter().enumerate() {
        match connection.execute_count(statement).await {
            Ok(_) if index < last => {}
            Ok(_) => break,
            Err(PortError::Database(error)) if index == last => raised = Some(error),
            Err(error) => {
                return Err(Failure::Case(format!(
                    "trigger statement {index} failed before the final statement: {error}"
                )));
            }
        }
    }
    connection.release();
    port.close();
    let raised = raised.ok_or_else(|| "the final trigger statement did not raise".to_owned())?;
    let (Some(category), Some(native)) = (raised.category(), raised.native_code()) else {
        return Err(Failure::Case(format!(
            "the trigger raised an unclassified failure: {raised}"
        )));
    };
    Ok(Ran {
        emissions,
        observations: vec![
            (
                "errorClass",
                JsonValue::String(category_name(category).to_owned()),
            ),
            ("nativeCode", JsonValue::String(native.to_owned())),
            ("databaseCalls", count(statements.len())),
        ],
    })
}

/// An error case's authored trigger, which it states in `then.statements`.
fn trigger_statements(case: &Case) -> Result<Vec<Statement>, Unassembled> {
    match case.then().get("statements") {
        Some(JsonValue::Sequence(statements)) if !statements.is_empty() => {
            statements.iter().map(authored).collect()
        }
        _ => Err("the error case authors no trigger".to_owned()),
    }
}

fn trigger_emissions(statements: &[Statement]) -> Vec<Emission> {
    statements
        .iter()
        .enumerate()
        .map(|(index, statement)| Emission::of(format!("/then/statements/{index}"), statement))
        .collect()
}

/// A neutral category as `m-db-error` spells it.
fn category_name(category: Category) -> &'static str {
    match category {
        Category::UniqueViolation => "uniqueViolation",
        Category::ConstraintViolation => "constraintViolation",
        Category::Deadlock => "deadlock",
        Category::LockWaitTimeout => "lockWaitTimeout",
    }
}

/// An authored statement entry: its Postgres text, and its binds, each a
/// scalar whose literal decides its carrier, since authored DML names no
/// declaration.
fn authored(entry: &JsonValue) -> Result<Statement, Unassembled> {
    let JsonValue::Mapping(entry) = entry else {
        return Err("a statement entry is not a mapping".to_owned());
    };
    let sql = match entry.get("sql") {
        Some(JsonValue::Mapping(sql)) => match sql.get("postgres") {
            Some(JsonValue::String(sql)) => sql.clone(),
            _ => return Err("a statement entry has no postgres text".to_owned()),
        },
        _ => return Err("a statement entry's sql is not dialect-keyed".to_owned()),
    };
    let binds = match entry.get("binds") {
        None => Vec::new(),
        Some(JsonValue::Sequence(binds)) => binds
            .iter()
            .map(|bind| match bind {
                JsonValue::Integer(integer) => integer
                    .as_i64()
                    .map(|integer| Bind::Scalar(parallax::Value::Int64(integer)))
                    .ok_or_else(|| "an integer bind exceeds int64".to_owned()),
                JsonValue::String(text) => Ok(Bind::Scalar(parallax::Value::String(text.clone()))),
                JsonValue::Bool(boolean) => Ok(Bind::Scalar(parallax::Value::Boolean(*boolean))),
                JsonValue::Null => Ok(Bind::Scalar(parallax::Value::Null)),
                _ => Err("an authored bind is not a scalar literal".to_owned()),
            })
            .collect::<Result<_, _>>()?,
        Some(_) => return Err("a statement entry's binds are not a list".to_owned()),
    };
    Ok(Statement::new(sql, binds))
}

/// Loads `fixtures` over the control connection: each row's cells resolved
/// through its entity's attributes and inserted, in table order, into the
/// table the binding places its entity in.
async fn seed(
    database: &TestDatabase,
    model: &DomainModel,
    resolved: &ResolvedBinding,
    fixtures: &Mapping,
) -> Result<(), Unassembled> {
    let quote = |identifier: &str| parallax_postgres::DIALECT.quote(identifier).into_owned();
    for (name, rows) in fixtures.iter() {
        let entity = corpus::entity(model, name)?;
        let table = resolved
            .table(entity)
            .ok_or_else(|| format!("{name} owns no table its rows could load into"))?;
        let JsonValue::Sequence(rows) = rows else {
            return Err(format!("the fixtures of {name} are not a list"));
        };
        for row in rows {
            let JsonValue::Mapping(row) = row else {
                return Err(format!("a fixture row of {name} is not a mapping"));
            };
            let cells = writes::values(entity, row)?
                .into_iter()
                .map(|(attribute, value)| (quote(attribute.column()), sql_literal(&value)));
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

/// `value` as a SQL literal the server reads into the column it is
/// inserted into.
fn sql_literal(value: &parallax::Value) -> String {
    match wire::literal(value) {
        JsonValue::Null => "null".to_owned(),
        JsonValue::Bool(boolean) => boolean.to_string(),
        JsonValue::Integer(integer) => integer.to_string(),
        JsonValue::Float(float) => float.to_string(),
        JsonValue::String(text) => match value {
            parallax::Value::Bytes(_) => format!("'\\x{text}'"),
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
