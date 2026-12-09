//! What a reader asks for, and the one read path every reader shares.

use std::any::TypeId;
use std::future::{Future, IntoFuture};
use std::marker::PhantomData;
use std::pin::Pin;

use parallax_core::{
    EntityRow, Error, ErrorKind, Fetched, MemberCells, ObjectQuery, Origin, ReadPlan, Value,
    entity_named,
};

use crate::database::Root;
use crate::entity::Entity;
use crate::field_type::FieldType;
use crate::snapshot::{Node, Representation, Snapshot, Wire};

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
            .next_decoded(|value| T::CODEC.and_then(|codec| codec.decode(value)))
    }
}

/// The managed values of a struct's fields, written in declaration order.
#[doc(hidden)]
#[derive(Default)]
pub struct MemberWriter(Vec<Option<Value>>);

impl MemberWriter {
    pub fn write<T: FieldType>(&mut self, field: &T) {
        let codec = T::CODEC.unwrap_or_else(|| unreachable!());
        self.0.push(Some(codec.encode(field)));
    }

    pub(crate) fn row(self) -> EntityRow {
        self.0.into_iter().collect()
    }
}

/// A condition on one entity's rows.
pub struct Predicate<E> {
    member: &'static str,
    value: Value,
    entity: PhantomData<fn() -> E>,
}

impl<E> Predicate<E> {
    pub(crate) fn equals(member: &'static str, value: Value) -> Self {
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
}

pub(crate) mod sealed {
    use super::{Error, Fetched, Origin, ReadPlan, Root};

    /// A query lowered against the model its root serves.
    pub trait Lowered {
        fn plan(self, root: &Root) -> Result<ReadPlan, Error>;
    }

    /// A reader's connection and origin.
    pub trait ReadSource: Sync {
        fn root(&self) -> &Root;

        fn origin(&self) -> Origin;

        /// Runs `plan` on the reader's connection.
        fn fetch<'a>(
            &'a self,
            plan: &'a ReadPlan,
        ) -> std::pin::Pin<Box<dyn Future<Output = Result<Fetched, Error>> + Send + 'a>>;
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
        let query = self.predicate.map_or(ObjectQuery::All, |predicate| {
            ObjectQuery::Equals(predicate.member.to_owned(), predicate.value)
        });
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
        let fetched = reader.fetch(&plan).await?;
        Snapshot::publish(reader.root(), &fetched, reader.origin())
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
