//! What a reader asks for, and the one read path every reader shares.

use std::any::TypeId;
use std::future::{Future, IntoFuture};
use std::marker::PhantomData;
use std::pin::Pin;

use parallax_core::{
    Comparison, ConversionError, EntityMetadata, EntityRow, Error, ErrorKind, Fetched, MemberCells,
    MemberPosition, ObjectQuery, Operand, Origin, Path, Payload, ReadPlan, Value, entity_named,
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

/// A condition on the rows of the entity `E`.
pub struct Predicate<E> {
    /// The canonical tree, or the first operand Parallax cannot store,
    /// which awaiting the read reports.
    tree: Result<parallax_core::Predicate, OperandRefused>,
    entity: PhantomData<fn() -> E>,
}

/// An operand a field's type could not give a managed value.
struct OperandRefused {
    member: &'static str,
    refused: ConversionError,
}

impl<E> Predicate<E> {
    fn new(tree: Result<parallax_core::Predicate, OperandRefused>) -> Self {
        Self {
            tree,
            entity: PhantomData,
        }
    }

    /// The predicate selecting every row.
    pub(crate) fn always() -> Self {
        Self::new(Ok(parallax_core::Predicate::Constant(true)))
    }

    /// The comparison of the member `member` with an operand's managed
    /// value.
    pub(crate) fn compare(
        operator: Comparison,
        member: &'static str,
        value: Result<Value, ConversionError>,
    ) -> Self {
        Self::new(
            value
                .map(|value| parallax_core::Predicate::Compare {
                    operator,
                    subject: Path::member(member),
                    operand: Operand::Managed(value),
                })
                .map_err(|refused| OperandRefused { member, refused }),
        )
    }

    /// The canonical tree, or the refusal of the operand it could not hold.
    fn into_tree(self) -> Result<parallax_core::Predicate, Error> {
        self.tree.map_err(|OperandRefused { member, refused }| {
            Error::new(
                ErrorKind::Usage,
                "operand-invalid",
                format!("{member} is compared with a value Parallax cannot store: {refused}"),
            )
        })
    }
}

/// A Typed query over the entity `T`, which reads its structs.
pub struct TypedQuery<T> {
    predicate: Predicate<T>,
}

impl<T> TypedQuery<T> {
    pub(crate) fn new(predicate: Predicate<T>) -> Self {
        Self { predicate }
    }
}

/// A Wire query over the entity it names, which reads its rows.
///
/// Behind the `serde` feature it also deserializes from a query document,
/// the canonical Object Query a serving request carries.
#[derive(Debug, Clone)]
pub struct WireQuery {
    entity: String,
    query: ObjectQuery,
}

impl WireQuery {
    pub(crate) fn of(entity: String, query: ObjectQuery) -> Self {
        Self { entity, query }
    }

    fn filtered(self, predicate: parallax_core::Predicate) -> Self {
        Self {
            query: ObjectQuery { predicate },
            ..self
        }
    }
}

impl Wire {
    /// Every row of the entity the name `entity` spells, such as
    /// `sales.Order`, or `Order` where one namespace declares it.
    #[must_use]
    pub fn query(entity: impl Into<String>) -> WireQuery {
        WireQuery::of(
            entity.into(),
            ObjectQuery {
                predicate: parallax_core::Predicate::Constant(true),
            },
        )
    }
}

impl WireQuery {
    /// The rows whose member `member` equals `value`, in place of any
    /// condition the query held.
    #[must_use]
    pub fn eq(self, member: impl Into<String>, value: impl Into<Value>) -> Self {
        self.filtered(parallax_core::Predicate::Compare {
            operator: Comparison::Eq,
            subject: Path::named(member),
            operand: Operand::Managed(value.into()),
        })
    }

    /// The rows whose member `member` equals one of `values`, which is not
    /// empty, in place of any condition the query held.
    #[must_use]
    pub fn is_in<V: Into<Value>>(
        self,
        member: impl Into<String>,
        values: impl IntoIterator<Item = V>,
    ) -> Self {
        self.filtered(parallax_core::Predicate::Membership {
            subject: Path::named(member),
            operands: values
                .into_iter()
                .map(|value| Operand::Managed(value.into()))
                .collect(),
        })
    }
}

pub(crate) mod sealed {
    use super::{Error, Fetched, Origin, ReadPlan, Root};

    /// A query resolved against the model its root serves.
    pub trait IntoReadPlan {
        fn into_read_plan(self, root: &Root) -> Result<ReadPlan, Error>;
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

/// What a read takes: a [`TypedQuery`], which reads structs, or a
/// [`WireQuery`], which reads rows.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a query",
    label = "not a query",
    note = "a read takes `Order::filter(..)`, `Order::all()` or a `WireQuery`"
)]
pub trait Query: sealed::IntoReadPlan + Send {
    type Target: Representation;
}

impl<T: Entity> sealed::IntoReadPlan for TypedQuery<T> {
    fn into_read_plan(self, root: &Root) -> Result<ReadPlan, Error> {
        let entity = root.entity_of(TypeId::of::<T>(), &T::IDENTITY)?;
        let predicate = self.predicate.into_tree()?;
        ReadPlan::new(entity, ObjectQuery { predicate })
    }
}

impl<T: Entity> Query for TypedQuery<T> {
    type Target = T;
}

impl sealed::IntoReadPlan for WireQuery {
    fn into_read_plan(self, root: &Root) -> Result<ReadPlan, Error> {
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
        let plan = query.into_read_plan(reader.root())?;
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
