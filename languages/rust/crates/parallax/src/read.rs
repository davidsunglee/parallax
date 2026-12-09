//! What a reader asks for, and the one read path every reader shares.

use std::any::TypeId;
use std::future::{Future, IntoFuture};
use std::marker::PhantomData;
use std::pin::Pin;

use parallax_core::{
    ConversionError, EntityMetadata, EntityRow, Error, ErrorKind, Fetched, MemberCells,
    MemberPosition, ObjectQuery, Origin, Payload, ReadPlan, Value, entity_named,
};

use crate::database::Root;
use crate::entity::Entity;
use crate::field_type::FieldType;
use crate::snapshot::{Node, Representation, Snapshot, Wire};
use crate::write::Assignment;

/// One fetched row's members, which a derived struct reads in declaration
/// order.
#[doc(hidden)]
pub struct MemberReader<'f>(MemberCells<'f>);

impl<'f> MemberReader<'f> {
    pub(crate) fn new(cells: MemberCells<'f>) -> Self {
        Self(cells)
    }

    /// The next member's value, as the field's type.
    ///
    /// # Errors
    ///
    /// When the stored value is not one the member admits.
    pub fn read<T: FieldType>(&mut self) -> Result<T, Error> {
        self.0
            .next_decoded(|value| T::CODEC.map_or(Err(None), |codec| codec.decode(value)))
    }

    /// The next member's managed value.
    pub(crate) fn value(&mut self) -> Result<Value, Error> {
        self.0.next_value()
    }
}

/// The managed values of a struct's fields and the framework-owned values
/// beside it, or the members a draft assigns, written in member order into a
/// row of every member of the entity. A writer of what a write source
/// carries passes over every member but the key and the framework-owned
/// ones.
#[doc(hidden)]
pub struct MemberWriter<'m> {
    entity: EntityMetadata<'m>,
    kept: Kept,
    /// Each member's value, or why Parallax cannot store the value it was
    /// given, beside the place its author stated it: a draft's assignment
    /// where it was first made, and a struct's every field at once, so its
    /// fields keep declaration order.
    values: Vec<Option<(u64, Result<Value, ConversionError>)>>,
}

/// The members a writer keeps.
#[derive(Clone, Copy)]
enum Kept {
    Every,
    /// What a write source carries.
    Source,
}

impl<'m> MemberWriter<'m> {
    /// A writer of every member of `entity`.
    pub(crate) fn all(entity: EntityMetadata<'m>) -> Self {
        Self {
            entity,
            kept: Kept::Every,
            values: Vec::new(),
        }
    }

    /// A writer of what a write source of `entity` carries: its key members
    /// and its framework-owned ones, a versioned object's version among them.
    pub(crate) fn source(entity: EntityMetadata<'m>) -> Self {
        Self {
            kept: Kept::Source,
            ..Self::all(entity)
        }
    }

    pub fn write<T: FieldType>(&mut self, field: &T) {
        self.push(|| Some((0, field)));
    }

    pub fn assign<T: FieldType>(&mut self, assignment: &Assignment<T>) {
        self.push(|| assignment.value());
    }

    /// Passes over a member a draft does not hold.
    pub fn skip(&mut self) {
        self.values.push(None);
    }

    /// Writes a framework-owned member's managed value.
    pub(crate) fn put(&mut self, value: Value) {
        let kept = self.kept();
        self.values.push(kept.then_some((0, Ok(value))));
    }

    /// Whether the writer keeps the member it writes next.
    fn kept(&self) -> bool {
        match self.kept {
            Kept::Every => true,
            Kept::Source => {
                let attribute = self.entity.member(MemberPosition::new(self.values.len()));
                attribute.is_primary_key() || attribute.framework_owned()
            }
        }
    }

    fn push<'v, T: FieldType + 'v>(&mut self, value: impl FnOnce() -> Option<(u64, &'v T)>) {
        let encoded = self.kept().then(value).flatten().map(|(stated, value)| {
            let codec = T::CODEC.unwrap_or_else(|| unreachable!());
            (stated, codec.encode(value))
        });
        self.values.push(encoded);
    }

    /// The row of every member, each value as its declared type spells it;
    /// a write payload stays as stated, since core's admission normalizes
    /// it. A struct a snapshot holds was read or admitted, so each of its
    /// values converts.
    pub(crate) fn row(self) -> EntityRow {
        self.values
            .into_iter()
            .map(Some)
            .chain(std::iter::repeat(None))
            .zip(self.entity.attributes())
            .map(|(value, attribute)| {
                value
                    .flatten()
                    .and_then(|(_, value)| value.ok())
                    .map(|value| value.canonical(attribute.neutral_type()))
            })
            .collect()
    }

    /// Each member written, in the order its author stated it.
    pub(crate) fn stated(self) -> Payload {
        let mut stated: Vec<_> = self
            .values
            .into_iter()
            .enumerate()
            .filter_map(|(position, value)| {
                value.map(|(stated, value)| (stated, MemberPosition::new(position), value))
            })
            .collect();
        stated.sort_by_key(|(stated, ..)| *stated);
        Payload::Positioned(
            stated
                .into_iter()
                .map(|(_, member, value)| (member, value))
                .collect(),
        )
    }
}

/// A condition on one entity's rows.
pub struct Predicate<E> {
    member: &'static str,
    /// The operand's managed value, or why Parallax cannot compare with it,
    /// which awaiting the read reports.
    value: Result<Value, ConversionError>,
    entity: PhantomData<fn() -> E>,
}

impl<E> Predicate<E> {
    pub(crate) fn equals(member: &'static str, value: Result<Value, ConversionError>) -> Self {
        Self {
            member,
            value,
            entity: PhantomData,
        }
    }
}

/// A Typed query over the entity `T`.
pub struct EntityQuery<T> {
    predicate: Option<Predicate<T>>,
}

impl<T> EntityQuery<T> {
    pub(crate) fn new(predicate: Option<Predicate<T>>) -> Self {
        Self { predicate }
    }
}

/// A Wire query over the entity it names.
#[derive(Debug, Clone)]
pub struct WireQuery {
    entity: String,
    query: ObjectQuery,
}

impl Wire {
    /// Every row of the entity of the canonical name `entity`, such as
    /// `sales.Order`.
    #[must_use]
    pub fn query(entity: impl Into<String>) -> WireQuery {
        WireQuery {
            entity: entity.into(),
            query: ObjectQuery::All,
        }
    }
}

impl WireQuery {
    /// The rows whose member `member` equals `value`.
    #[must_use]
    pub fn eq(self, member: impl Into<String>, value: impl Into<Value>) -> Self {
        Self {
            query: ObjectQuery::Equals(member.into(), value.into()),
            ..self
        }
    }

    /// The rows whose member `member` equals one of `values`, which is not
    /// empty.
    #[must_use]
    pub fn is_in<V: Into<Value>>(
        self,
        member: impl Into<String>,
        values: impl IntoIterator<Item = V>,
    ) -> Self {
        Self {
            query: ObjectQuery::In(member.into(), values.into_iter().map(Into::into).collect()),
            ..self
        }
    }
}

pub(crate) mod sealed {
    use super::{Error, Fetched, Origin, ReadPlan, Root};

    /// A query lowered against the model its root serves.
    pub trait Lowered {
        fn plan(self, root: &Root) -> Result<ReadPlan, Error>;
    }

    /// The rows a read fetched, and the origin they carry.
    pub type Fetching<'a> =
        std::pin::Pin<Box<dyn Future<Output = Result<(Fetched, Origin), Error>> + Send + 'a>>;

    /// A reader's connection.
    pub trait ReadSource: Sync {
        fn root(&self) -> &Root;

        /// Runs `plan` on the reader's connection.
        fn fetch<'a>(&'a self, plan: &'a ReadPlan) -> Fetching<'a>;
    }
}

/// What `find` takes: a Typed query, which reads structs, or a Wire query,
/// which reads rows.
pub trait Query: sealed::Lowered + Send {
    type Target: Representation;
}

impl<T: Entity> sealed::Lowered for EntityQuery<T> {
    fn plan(self, root: &Root) -> Result<ReadPlan, Error> {
        let entity = root.entity_of(TypeId::of::<T>(), &T::IDENTITY)?;
        let query = match self.predicate {
            None => ObjectQuery::All,
            Some(Predicate { member, value, .. }) => {
                let value = value.map_err(|refused| {
                    Error::new(
                        ErrorKind::Usage,
                        "operand-invalid",
                        format!(
                            "{member} is compared with a value Parallax cannot store: {refused}"
                        ),
                    )
                })?;
                ObjectQuery::Equals(member.to_owned(), value)
            }
        };
        ReadPlan::new(entity, query)
    }
}

impl<T: Entity> Query for EntityQuery<T> {
    type Target = T;
}

impl sealed::Lowered for WireQuery {
    fn plan(self, root: &Root) -> Result<ReadPlan, Error> {
        ReadPlan::new(entity_named(root.model(), &self.entity)?, self.query)
    }
}

impl Query for WireQuery {
    type Target = Wire;
}

/// A reader: a scope, or either kind of transaction's context. A read helper
/// takes `&impl Readable` and works on each.
pub trait Readable: sealed::ReadSource {
    /// Every row `query` selects, read when the request is awaited.
    fn find<Q: Query>(&self, query: Q) -> Find<'_, Self, Q>
    where
        Self: Sized,
    {
        Find {
            reader: self,
            query,
        }
    }
}

impl<S: sealed::ReadSource> Readable for S {}

type Pending<'r, T> = Pin<Box<dyn Future<Output = Result<T, Error>> + Send + 'r>>;

/// A read not yet sent, which awaiting runs.
#[must_use = "a read runs only when it is awaited"]
pub struct Find<'r, S, Q> {
    reader: &'r S,
    query: Q,
}

impl<'r, S: sealed::ReadSource, Q: Query + 'r> Find<'r, S, Q> {
    /// The one row the query selects.
    ///
    /// Awaiting it fails with [`ErrorKind::NoResult`] when the query selects
    /// none, and [`ErrorKind::TooManyResults`] when it selects more.
    pub fn one(self) -> FindOne<'r, S, Q> {
        FindOne(self)
    }

    /// The row the query selects, if it selects one.
    ///
    /// Awaiting it fails with [`ErrorKind::TooManyResults`] when the query
    /// selects more than one.
    pub fn optional(self) -> FindOptional<'r, S, Q> {
        FindOptional(self)
    }

    async fn snapshot(self) -> Result<Snapshot<Q::Target>, Error> {
        let Self { reader, query } = self;
        let plan = query.plan(reader.root())?;
        let (fetched, origin) = reader.fetch(&plan).await?;
        Snapshot::publish(reader.root(), &fetched, origin)
    }

    async fn at_most_one(self) -> Result<Option<Node<Q::Target>>, Error> {
        let snapshot = self.snapshot().await?;
        if snapshot.len() > 1 {
            return Err(Error::new(
                ErrorKind::TooManyResults,
                "too-many-results-found",
                format!(
                    "the query selected {} rows where it asked for one",
                    snapshot.len()
                ),
            ));
        }
        Ok(snapshot.first())
    }
}

impl<'r, S: sealed::ReadSource, Q: Query + 'r> IntoFuture for Find<'r, S, Q> {
    type Output = Result<Snapshot<Q::Target>, Error>;
    type IntoFuture = Pending<'r, Snapshot<Q::Target>>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(self.snapshot())
    }
}

/// A read of exactly one row, not yet sent.
#[must_use = "a read runs only when it is awaited"]
pub struct FindOne<'r, S, Q>(Find<'r, S, Q>);

impl<'r, S: sealed::ReadSource, Q: Query + 'r> IntoFuture for FindOne<'r, S, Q> {
    type Output = Result<Node<Q::Target>, Error>;
    type IntoFuture = Pending<'r, Node<Q::Target>>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(async move {
            self.0.at_most_one().await?.ok_or_else(|| {
                Error::new(
                    ErrorKind::NoResult,
                    "no-result-found",
                    "the query selected no row where it asked for one",
                )
            })
        })
    }
}

/// A read of at most one row, not yet sent.
#[must_use = "a read runs only when it is awaited"]
pub struct FindOptional<'r, S, Q>(Find<'r, S, Q>);

impl<'r, S: sealed::ReadSource, Q: Query + 'r> IntoFuture for FindOptional<'r, S, Q> {
    type Output = Result<Option<Node<Q::Target>>, Error>;
    type IntoFuture = Pending<'r, Option<Node<Q::Target>>>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(self.0.at_most_one())
    }
}
