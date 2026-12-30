//! A set-up case performed once: its `when` driven in the case's shape through
//! the shipped API, or replayed on raw sessions of the shipped port.

pub(crate) mod boundary;
pub(crate) mod conflict;
mod edit;
pub(crate) mod provenance;
pub(crate) mod read;
mod rejected;
pub(crate) mod scenario;
pub(crate) mod sessions;
pub(crate) mod write_sequence;

use std::collections::BTreeMap;
use std::future::Future;

use parallax::{
    EntityMetadata, RelationshipCardinality, RelationshipKind, RelationshipMetadata, Value,
    WireQuery,
};
use parallax_core::WIRE_TYPE_KEY;
use parallax_fixture_db::Provisioner;
use parallax_yaml_json::{JsonValue, Mapping, from_value};
use tokio::task::LocalSet;

use crate::api_calls::objects::Object;
use crate::api_calls::{ApiCalls, Form};
use crate::case::Case;
use crate::corpus::Unassembled;
use crate::json::{member, sequence};
use crate::observations::{Emission, Observations};
use crate::set_up::options::Options;
use crate::set_up::{SetUpCase, Store};
use boundary::Boundary;
pub use rejected::{refuse, rejected_model};

/// Why performing a case produced no observations.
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

impl SetUpCase<'_> {
    /// Performs the case once through `calls`, and observes the lifecycle it
    /// delivered where the case states one. On the stand-in, an error case
    /// presents its trigger and observes nothing.
    ///
    /// # Errors
    ///
    /// A call fails where the case states no failure, `calls` does not hold
    /// the one call a step makes, or the case states what Rust does not
    /// perform in their form.
    pub async fn perform(self, calls: &ApiCalls) -> Result<Observations, Failure> {
        self.walk(calls).await
    }

    /// Performs the case within a [`LocalSet`] of its own, since the tasks
    /// holding a scenario's transactions and a replay's sessions are not
    /// `Send`.
    pub(crate) async fn walk(&self, calls: &ApiCalls) -> Result<Observations, Failure> {
        LocalSet::new().run_until(self.walk_locally(calls)).await
    }

    async fn walk_locally(&self, calls: &ApiCalls) -> Result<Observations, Failure> {
        let observations = match self.case.shape.as_str() {
            shape
                if calls.form() == Form::Typed
                    && !matches!(
                        shape,
                        "read" | "writeSequence" | "scenario" | "rejected" | "edit" | "boundary"
                    ) =>
            {
                return Err(Failure::Case(format!(
                    "Rust performs no {shape} case through Typed calls"
                )));
            }
            _ if self.case.choreographed() => return self.replay().await,
            "error" => return self.trigger().await,
            "read" => return read::read(self, calls).await,
            "writeSequence" => write_sequence::run(self, calls).await?,
            "scenario" => scenario::run(self, calls).await?,
            "conflict" => conflict::run(self, calls).await?,
            "rejected" => rejected::run(self, calls).await?,
            "edit" => edit::run(self, calls).await?,
            "boundary" => boundary::run(self, calls).await?,
            shape => return Err(Failure::Case(format!("Rust runs no {shape} case"))),
        };
        let delivered = self.lifecycle(&observations.emissions)?;
        let observations = observations.through(calls.form());
        Ok(match delivered {
            Some((name, delivered)) => observations.with(name, delivered),
            None => observations,
        })
    }

    /// The observation of the lifecycle delivered so far, by a run that presented
    /// `emissions`, where the case states one.
    fn lifecycle(
        &self,
        emissions: &[Emission],
    ) -> Result<Option<(&'static str, JsonValue)>, Unassembled> {
        let name = "executionLifecycle";
        let stated = self.case.then().get(name);
        stated
            .map(|_| Ok((name, self.ledger.observation(self.case, emissions)?)))
            .transpose()
    }

    /// Replays the case's choreography on two sessions, each held at the
    /// isolation level the case resolves, then reads back the tables it
    /// states.
    async fn replay(&self) -> Result<Observations, Failure> {
        let Store::Live(database) = &self.store else {
            return Err(Failure::Case(
                "a choreography needs two sessions of a database".to_owned(),
            ));
        };
        let isolation = self.options.resolved().isolation();
        let replayed = sessions::replay(self.case, database, isolation).await?;
        Ok(match self.table_state().await? {
            Some(state) => replayed.with("tableState", state),
            None => replayed,
        })
    }

    async fn trigger(&self) -> Result<Observations, Failure> {
        match &self.store {
            Store::Live(database) => sessions::trigger(self.case, database).await,
            Store::Offline(_) | Store::Refusing => {
                let statements = sessions::trigger_statements(self.case)?;
                let presented = sessions::trigger_emissions(&statements);
                Ok(Observations::new(presented, []))
            }
        }
    }
}

/// Sets `case` up on a database `provisioner` makes, and performs it through
/// `calls`.
///
/// # Errors
///
/// The case cannot be set up, or performing it fails as
/// [`SetUpCase::perform`] does.
///
/// # Panics
///
/// Within an asynchronous execution context, since it blocks on a runtime of
/// its own.
pub fn run(
    case: &Case,
    calls: &ApiCalls,
    provisioner: &Provisioner,
) -> Result<Observations, Failure> {
    drive(async { case.set_up(provisioner).await?.perform(calls).await })
}

/// Compiles `case`: the statements the shipped API presents to the stand-in,
/// which executes none of them.
///
/// # Errors
///
/// The case cannot be set up, or the API refuses it.
///
/// # Panics
///
/// Within an asynchronous execution context, since it blocks on a runtime of
/// its own.
pub fn compile(case: &Case) -> Result<Vec<Emission>, Failure> {
    drive(async {
        let set_up = case.set_up_offline().await?;
        let observations = set_up.perform(&ApiCalls::wire()).await?;
        Ok(observations.emissions)
    })
}

/// Runs `work` to completion on a runtime of its own.
pub(crate) fn drive<T>(work: impl Future<Output = Result<T, Failure>>) -> Result<T, Failure> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|error| Failure::Case(format!("no runtime for the run: {error}")))?;
    runtime.block_on(work)
}

/// What the steps of a case ask of the calls that perform it, beside its writes.
pub(crate) struct StatedCalls<'c> {
    /// The Object Query each reading step states, by its index: a read case's one
    /// read as step 0, as the read of the object an edit case edits is, a
    /// scenario's finds, and the read arranging the object a keyed write action is
    /// handed. A boundary's reads name no query, and are of the row its model has
    /// for them.
    pub(crate) reads: BTreeMap<usize, JsonValue>,
    /// The entity a boundary allocates a key of ahead of an insertion, if of any.
    pub(crate) allocated: Option<EntityMetadata<'c>>,
}

impl<'c> StatedCalls<'c> {
    pub(crate) fn of(case: &'c Case) -> Result<Self, Unassembled> {
        let reads = match case.shape.as_str() {
            "boundary" => {
                let boundary = Boundary::of(case, &Options::of(case)?)?;
                return Ok(Self {
                    reads: boundary.stated_reads(case)?,
                    allocated: boundary.allocated(case.model()?)?,
                });
            }
            "edit" => BTreeMap::from([(0, edit::source(case)?.clone())]),
            "scenario" => finds(case)?,
            _ => {
                let query = case.when().get("objectQuery").cloned();
                query.into_iter().map(|query| (0, query)).collect()
            }
        };
        Ok(Self {
            reads,
            allocated: None,
        })
    }
}

/// The Object Query of each step of the scenario `case` states that reads.
fn finds(case: &Case) -> Result<BTreeMap<usize, JsonValue>, Unassembled> {
    let steps = sequence(case.when().get("scenario")).iter().enumerate();
    steps
        .filter_map(|(index, step)| {
            let query = match member(step, "objectQuery") {
                Some(query) => Ok(Some(query.clone())),
                None => provenance::arranging_read(case, step),
            };
            query
                .map(|query| query.map(|query| (index, query)))
                .transpose()
        })
        .collect()
}

/// The query an authored Object Query document spells, read by the
/// production reader.
pub(crate) fn object_query(document: &JsonValue) -> Result<WireQuery, Unassembled> {
    from_value::<WireQuery>(document)
        .map_err(|error| format!("the objectQuery is no Object Query: {error}"))
}

/// The target an authored Object Query document names.
pub(crate) fn queried(document: &JsonValue) -> Result<&str, Unassembled> {
    match member(document, "target") {
        Some(JsonValue::String(target)) => Ok(target),
        _ => Err("an objectQuery names no target".to_owned()),
    }
}

/// Whether `relationship` reaches many entities from one.
pub(crate) fn reaches_many(relationship: RelationshipMetadata<'_>) -> bool {
    match relationship.kind() {
        RelationshipKind::Defining { cardinality, .. } => {
            cardinality == RelationshipCardinality::OneToMany
        }
        RelationshipKind::Reverse { reverse_of } => matches!(
            reverse_of.kind(),
            RelationshipKind::Defining {
                cardinality: RelationshipCardinality::ManyToOne,
                ..
            }
        ),
    }
}

/// The concrete entity of a root's Wire value `fields` under `target`: the
/// one its `_type` names, or the target itself outside a family.
pub(crate) fn concrete_of<'m>(
    target: EntityMetadata<'m>,
    fields: &Mapping,
) -> Result<EntityMetadata<'m>, String> {
    match fields.get(WIRE_TYPE_KEY) {
        Some(JsonValue::String(named)) => {
            concrete_named(target, Some(&Value::String(named.clone())))
        }
        _ => Ok(target),
    }
}

/// The concrete entity of `object`, one a read of `target` reached, whose Wire
/// value is projected only where the target selects several.
pub(crate) fn concrete_in<'m>(
    target: EntityMetadata<'m>,
    object: &dyn Object,
) -> Result<EntityMetadata<'m>, String> {
    let mut concretes = target.concretes();
    match (concretes.next(), concretes.next()) {
        (Some(only), None) => Ok(only),
        _ => concrete_named(target, object.to_wire().get(WIRE_TYPE_KEY)),
    }
}

/// The concrete entity `target` selects whose `_type` is `named`.
fn concrete_named<'m>(
    target: EntityMetadata<'m>,
    named: Option<&Value>,
) -> Result<EntityMetadata<'m>, String> {
    target
        .concretes()
        .find(|concrete| concrete.wire_type() == named)
        .ok_or_else(|| format!("{} selects no concrete {named:?}", target.identity()))
}
