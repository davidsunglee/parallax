//! A case set up: its model placed by its binding, its starting rows, and a
//! root connected over them, on a database the fixture crate provisions or on
//! an offline port, with the clock, options and recorder its performance uses.

pub(crate) mod clock;
pub(crate) mod fault;
pub(crate) mod fixtures;
pub(crate) mod given;
pub(crate) mod options;
pub(crate) mod standin;

use std::borrow::Cow;
use std::future::{Future, IntoFuture};
use std::pin::Pin;
use std::sync::Arc;

use parallax::__private::authored_query;
use parallax::{
    Database, DatabaseModel, DomainModel, EntityMetadata, ModelSelection, Query, ScopedDatabase,
    ServingModel, TypedModel, prepare_model,
};
use parallax_core::{DatabaseAdapter, DatabaseBinding, ObjectQuery, ResolvedBinding};
use parallax_fixture_db::{PINNED_POSTGRES, Provisioner, TestDatabase};
use parallax_postgres::{PostgresAdapter, PostgresBinding};
use parallax_yaml_json::JsonValue;

use crate::api_calls::Form;
use crate::api_calls::authored::Asked;
use crate::case::Case;
use crate::corpus::{self, Unassembled};
use crate::observations::lifecycle::Ledger;
use crate::perform::boundary::Outcome;
use crate::perform::write_sequence::{Mutation, Write};
use crate::perform::{Failure, object_query};
use crate::wire;
use clock::ScriptedClock;
use fault::{Fault, FaultingAdapter};
use options::Options;
use standin::{OfflineAdapter, RefusingConnection, Standin, StandinConnection};

/// What a case's statements reach.
pub(crate) enum Store {
    /// A provisioned database, read back over its control connection.
    Live(Box<TestDatabase>),
    /// The stand-in, which executes nothing.
    Offline(Arc<Standin>),
    /// A port that fails every statement.
    Refusing,
}

/// Connects another root over the case's store, observed into its ledger and
/// serving its one model selection.
type Connector = Box<dyn Fn() -> Pin<Box<dyn Future<Output = Result<Database, parallax::Error>>>>>;

/// A case ready to be performed once.
pub struct SetUpCase<'c> {
    pub(crate) case: &'c Case,
    pub(crate) model: &'c DomainModel,
    pub(crate) resolved: ResolvedBinding,
    pub(crate) store: Store,
    pub(crate) ledger: Ledger,
    pub(crate) options: Options,
    connector: Connector,
    pub(crate) scoped: ScopedDatabase,
    pub(crate) clock: ScriptedClock,
}

impl Case {
    /// Sets the case up on a database `provisioner` makes on `pg-full`'s
    /// server: the tables its binding places its setup model in, the rows it
    /// starts from, and a root over them, whose connections meet the fault the
    /// case states.
    ///
    /// # Errors
    ///
    /// What the case runs against cannot be assembled.
    pub async fn set_up(&self, provisioner: &Provisioner) -> Result<SetUpCase<'_>, Unassembled> {
        let (options, placement) = (Options::of(self)?, Placement::of(self)?);
        let origin = Origin::of(self, &placement)?;
        let database = provisioner.provision(&PINNED_POSTGRES).await;
        database
            .create_tables(&origin.model, placement.binding.clone())
            .await;
        if self.loads_fixtures() {
            fixtures::seed(&database, &origin.model, &origin.resolved, self.fixtures()?).await?;
        }
        if let Some(entries) = self.given().get("corrupt") {
            fixtures::corrupt(&database, (&origin.model, &origin.resolved), entries).await?;
        }
        given::default_isolation(self, &database).await?;
        let placed = (&origin.model, &origin.resolved);
        let endpoint = options.actor().endpoint(&database, placed).await;
        let adapter = PostgresAdapter::builder(endpoint).build();
        let store = Store::Live(Box::new(database));
        let placed = (options, placement);
        match Fault::of(self)? {
            None => self.connect(placed, store, adapter).await,
            Some(fault) => {
                let outcome = Outcome::of(self, Some(fault), &placed.0)?;
                let commits = outcome == Outcome::Committed;
                let adapter = FaultingAdapter::new(adapter, fault, commits);
                self.connect(placed, store, adapter).await
            }
        }
    }

    /// Sets the case up on the stand-in, which holds its starting rows and
    /// executes no statement.
    ///
    /// # Errors
    ///
    /// What the case runs against cannot be assembled.
    pub async fn set_up_offline(&self) -> Result<SetUpCase<'_>, Unassembled> {
        let (options, placement) = (Options::of(self)?, Placement::of(self)?);
        let origin = Origin::of(self, &placement)?;
        let standin = Arc::new(Standin::default());
        if self.loads_fixtures() {
            for (name, rows) in self.fixtures()?.iter() {
                let entity = corpus::entity(&origin.model, name)?;
                standin.insert(&entity.identity().to_string(), starting_rows(entity, rows)?);
            }
        }
        let adapter = OfflineAdapter(StandinConnection(Arc::clone(&standin)));
        let store = Store::Offline(standin);
        self.connect((options, placement), store, adapter).await
    }

    /// Sets the case up on a port that fails every statement, holding no
    /// rows.
    pub(crate) async fn set_up_refusing(&self) -> Result<SetUpCase<'_>, Unassembled> {
        let adapter = OfflineAdapter(RefusingConnection);
        let placed = (Options::of(self)?, Placement::of(self)?);
        self.connect(placed, Store::Refusing, adapter).await
    }

    async fn connect<'c, A: DatabaseAdapter + Clone + 'static>(
        &'c self,
        (options, placement): (Options, Placement<'c>),
        store: Store,
        adapter: A,
    ) -> Result<SetUpCase<'c>, Unassembled> {
        let ledger = Ledger::default();
        let clock = ScriptedClock::default();
        let connector = match PreparedModel::placed(self, placement.binding)? {
            PreparedModel::Mirror(model) => connector(adapter, model, &ledger, &clock),
            PreparedModel::Described(model) => connector(adapter, model, &ledger, &clock),
        };
        let scoped = options
            .scope(connector().await.map_err(refused)?)
            .map_err(refused)?;
        Ok(SetUpCase {
            case: self,
            model: placement.model,
            resolved: placement.resolved,
            store,
            ledger,
            options,
            connector,
            scoped,
            clock,
        })
    }

    /// The document of the binding the case places its model with: the one it
    /// names, else the corpus-wide default.
    pub(crate) fn placed_by(&self) -> Result<Cow<'_, JsonValue>, Unassembled> {
        match self.binding() {
            Some(binding) => Ok(Cow::Borrowed(binding)),
            None => corpus::default_binding(self.root()).map(Cow::Owned),
        }
    }

    /// Whether the case starts from its model's fixtures: a write sequence or
    /// an error case only when it says so, and every other shape always.
    fn loads_fixtures(&self) -> bool {
        !matches!(self.shape.as_str(), "writeSequence" | "error")
            || matches!(self.given().get("fixtures"), Some(JsonValue::Bool(true)))
    }
}

/// What connects a root serving `model` through `adapter`, on `clock` and
/// observed into `ledger`.
fn connector<A: DatabaseAdapter + Clone + 'static, M: DatabaseModel + Send + 'static>(
    adapter: A,
    model: ModelSelection<M>,
    ledger: &Ledger,
    clock: &ScriptedClock,
) -> Connector {
    let serving_model = ServingModel::new(model);
    let (ledger, clock) = (ledger.clone(), clock.clone());
    Box::new(move || {
        let clock = clock.clone();
        Database::connect_serving_model(adapter.clone(), &serving_model)
            .clock(move || clock.now())
            .add_lifecycle_provider(ledger.provider())
            .into_future()
    })
}

fn refused(error: parallax::Error) -> Unassembled {
    Failure::Parallax(error).to_string()
}

/// The model a case's roots serve, prepared under the case's binding.
pub(crate) enum PreparedModel {
    /// The one its mirror's structs compose.
    Mirror(ModelSelection<TypedModel>),
    /// The one its descriptor forms, which serves no Typed read.
    Described(ModelSelection<DomainModel>),
}

impl PreparedModel {
    /// The model of `case`, which reaches no database.
    pub(crate) fn of(case: &Case) -> Result<Self, Unassembled> {
        Self::placed(case, binding_of(case)?)
    }

    /// The model of `case` placed by `binding`, under the edition its
    /// descriptor names.
    fn placed(case: &Case, binding: PostgresBinding) -> Result<Self, Unassembled> {
        let edition = corpus::stem(case.model_path().unwrap_or_default());
        match case.mirror() {
            Some(mirror) => prepare_model(mirror.clone(), binding, &edition).map(Self::Mirror),
            None => prepare_model(case.model()?.clone(), binding, &edition).map(Self::Described),
        }
        .map_err(refused)
    }

    /// The Object Query `document` spells, as its author stated it.
    pub(crate) fn stated(&self, document: &JsonValue) -> Result<ObjectQuery, Unassembled> {
        let query = object_query(document)?;
        match self {
            Self::Mirror(model) => authored_query(model, query),
            Self::Described(model) => authored_query(model, query),
        }
        .map(|(_, query)| query)
        .map_err(refused)
    }

    /// The query `author` answers in `form`, as a read under the model would
    /// take it.
    pub(crate) fn asked<Q: Query>(
        &self,
        form: Form,
        author: impl Fn() -> Result<Q, Unassembled>,
    ) -> Result<Asked, Failure> {
        fn under<M, Q: Query>(
            model: &ModelSelection<M>,
            form: Form,
            author: impl Fn() -> Result<Q, Unassembled>,
        ) -> Result<Asked, Failure> {
            let stated = match form {
                Form::Typed => {
                    let (entity, query) = authored_query(model, author()?)?;
                    Some((entity.identity().clone(), query))
                }
                Form::Wire => None,
            };
            Ok(Asked {
                stated,
                exported: model.wire_query(author()?),
            })
        }
        match self {
            Self::Mirror(model) => under(model, form, author),
            Self::Described(model) => under(model, form, author),
        }
    }
}

/// The rows the fixtures `rows` state for `entity`.
fn starting_rows(
    entity: EntityMetadata<'_>,
    rows: &JsonValue,
) -> Result<Vec<standin::Row>, Unassembled> {
    let name = entity.identity();
    let JsonValue::Sequence(rows) = rows else {
        return Err(format!("the fixtures of {name} are not a list"));
    };
    rows.iter()
        .map(|row| match row {
            JsonValue::Mapping(row) => fixtures::row(entity, row),
            _ => Err(format!("a fixture row of {name} is not a mapping")),
        })
        .collect()
}

/// The model a case reads through, the binding placing it and that placement.
struct Placement<'c> {
    model: &'c DomainModel,
    binding: PostgresBinding,
    resolved: ResolvedBinding,
}

impl<'c> Placement<'c> {
    fn of(case: &'c Case) -> Result<Self, Unassembled> {
        let model = case.model()?;
        let binding = binding_of(case)?;
        let resolved = parallax_core::resolve(&DatabaseBinding::from(binding.clone()), model)
            .map_err(|refusal| format!("the case binding does not place the model: {refusal}"))?;
        Ok(Self {
            model,
            binding,
            resolved,
        })
    }
}

/// The binding `case` places its model with.
fn binding_of(case: &Case) -> Result<PostgresBinding, Unassembled> {
    Ok(corpus::binding(case.placed_by()?.as_ref())?)
}

/// What a case's store is laid out from: its setup model and that model's
/// placement by the case's binding.
struct Origin {
    model: DomainModel,
    resolved: ResolvedBinding,
}

impl Origin {
    /// The origin of `case`, which reads through `placement`.
    fn of(case: &Case, placement: &Placement<'_>) -> Result<Self, Unassembled> {
        let path = case.setup_model_path()?;
        if Some(path) == case.model_path() {
            return Ok(Self {
                model: placement.model.clone(),
                resolved: placement.resolved.clone(),
            });
        }
        let model = corpus::model(case.root(), path)?;
        let resolved =
            parallax_core::resolve(&DatabaseBinding::from(placement.binding.clone()), &model)
                .map_err(|refusal| {
                    format!("the case binding does not place the setup model: {refusal}")
                })?;
        Ok(Self { model, resolved })
    }
}

impl SetUpCase<'_> {
    /// The database the case is set up on, none where it reaches none.
    #[must_use]
    pub fn database(&self) -> Option<&TestDatabase> {
        match &self.store {
            Store::Live(database) => Some(database),
            Store::Offline(_) | Store::Refusing => None,
        }
    }

    /// A scope over a root of its own, which holds no key another root
    /// reserved, taking the options the case requests.
    pub(crate) async fn own_scope(&self) -> Result<ScopedDatabase, Failure> {
        let database = (self.connector)().await?;
        Ok(self.options.scope(database)?)
    }

    /// Before a read of `entity`'s objects keyed `keys`, has the
    /// stand-in answer it with the rows it holds; a database needs no
    /// telling.
    pub(crate) fn expect_read(
        &self,
        entity: EntityMetadata<'_>,
        key: &str,
        keys: &[parallax::Value],
    ) {
        if let Store::Offline(standin) = &self.store {
            standin.answer(entity, key, keys);
        }
    }

    /// Before a read, has the stand-in answer it with `rows`, each
    /// in the order its entity declares its attributes.
    pub(crate) fn answer(&self, rows: Vec<Vec<wire::Cell>>) {
        if let Store::Offline(standin) = &self.store {
            standin.queue(rows);
        }
    }

    /// After a committed write, has the stand-in hold what it wrote, as a
    /// fixture would state it.
    pub(crate) fn wrote(&self, write: &Write) -> Result<(), Unassembled> {
        if let Store::Offline(standin) = &self.store {
            let row = fixtures::row(self.entity(&write.entity)?, write.row.stated())?;
            let (entity, key, rows) = (&write.entity, &write.key, std::slice::from_ref(&row));
            match write.mutation {
                Mutation::Insert => standin.insert(entity, rows.iter().cloned()),
                Mutation::Amend | Mutation::Replace => {
                    standin.amend(entity, key, rows);
                }
                Mutation::Delete | Mutation::Terminate => {
                    standin.delete(entity, key, rows);
                }
            }
        }
        Ok(())
    }

    /// Whether the case's statements reach no database.
    pub(crate) fn offline(&self) -> bool {
        !matches!(self.store, Store::Live(_))
    }

    pub(crate) fn entity(&self, name: &str) -> Result<EntityMetadata<'_>, Unassembled> {
        corpus::entity(self.model, name)
    }

    /// The concretes of `entity` an Object Query document `query` over it
    /// selects, in canonical order: every one, or those its `narrowTo`
    /// keeps.
    pub(crate) fn selected<'m>(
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
}

#[cfg(test)]
mod tests;
