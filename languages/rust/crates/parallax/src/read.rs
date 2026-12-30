//! What a reader asks for, and the one read path every reader shares.

use std::future::IntoFuture;
use std::marker::PhantomData;

use parallax_core::{
    AdoptedSelection, Comparison, ConversionError, EntityMetadata, EntityRow, Error, ErrorKind,
    FetchedGraph, FetchedRow, FieldPath, FieldPosition, FieldValue, IncludePath, ModelEdition,
    ModelSelection, ObjectOrigin, ObjectQuery, ReadPlan, ReadPurpose, ScalarInput, StandaloneRead,
    StreamRead, SubtypeSelection, TemporalIntervals, TemporalPin, TemporalSelections, Timestamp,
    TransactionAttempt, Value,
};

use crate::Pending;
use crate::checked::{CheckedSnapshot, CheckedSnapshotPage};
use crate::database::EntityReference;
use crate::entity::IncludePath as TypedIncludePath;
use crate::entity::{Entity, IntoSortKeys};
use crate::family::IsA;
use crate::field_type::{FieldKind, FieldType};
use crate::framework_owned::{Bitemporal, FrameworkOwned, Temporal, framework_owned};
use crate::snapshot::{Node, Publisher, Representation, Snapshot, SnapshotPage, Wire};
use crate::stream::{SnapshotStream, StreamReadSource};
use crate::typed_model::StructIndex;
use crate::write::Assignment;

/// One fetched or held row's fields, which a derived struct reads in
/// declaration order: its scalar attributes in their order, passing over each
/// framework-owned one, and its value objects, which follow every
/// attribute, in theirs.
#[doc(hidden)]
pub struct FieldReader<'f> {
    row: ReadRow<'f>,
    next: usize,
    next_value_object: usize,
}

/// The row a struct is read from.
enum ReadRow<'f> {
    Fetched(FetchedRow<'f>),
    /// A complete row of the entity.
    Held(EntityMetadata<'f>, EntityRow),
}

impl<'f> ReadRow<'f> {
    fn entity(&self) -> EntityMetadata<'f> {
        match self {
            Self::Fetched(row) => row.entity(),
            Self::Held(entity, _) => *entity,
        }
    }
}

impl<'f> FieldReader<'f> {
    pub(crate) fn new(row: FetchedRow<'f>) -> Self {
        Self::over(ReadRow::Fetched(row))
    }

    /// A reader of `row`, a complete row of `entity`.
    pub(crate) fn held(entity: EntityMetadata<'f>, row: EntityRow) -> Self {
        Self::over(ReadRow::Held(entity, row))
    }

    fn over(row: ReadRow<'f>) -> Self {
        let attributes = row.entity().attributes().count();
        Self {
            row,
            next: 0,
            next_value_object: attributes,
        }
    }

    /// The next field's value, as the field's type.
    ///
    /// # Errors
    ///
    /// When the stored value is not one the field admits.
    pub fn read<T: FieldType>(&mut self) -> Result<T, Error> {
        let field = match T::KIND {
            FieldKind::Scalar(_) => {
                let entity = self.row.entity();
                while entity
                    .field(FieldPosition::new(self.next))
                    .framework_owned()
                {
                    self.next += 1;
                }
                self.next += 1;
                FieldPosition::new(self.next - 1)
            }
            FieldKind::ValueObject(_) => {
                self.next_value_object += 1;
                FieldPosition::new(self.next_value_object - 1)
            }
        };
        // The provider reads each cell as its field's declared type, and the
        // row's shape decodes each document as the field's type declares it.
        let decode = |value| {
            T::CODEC
                .decode(value)
                .map_err(|failure| failure.unwrap_or_else(|| unreachable!()))
        };
        match &mut self.row {
            ReadRow::Fetched(row) => row.decoded(field, decode),
            ReadRow::Held(entity, row) => row.decoded(*entity, field, decode),
        }
    }

    /// The values of the row's framework-owned fields.
    pub(crate) fn framework_owned<F: FrameworkOwned>(&self) -> Result<F, Error> {
        match &self.row {
            ReadRow::Fetched(row) => {
                F::of(row.entity(), |field| row.value(field), row.intervals()?)
            }
            ReadRow::Held(entity, row) => framework_owned(*entity, row),
        }
    }

    /// What a write starting from the struct read from the row carries that
    /// the struct cannot hold, once every field is read: nothing for a held
    /// row, which no write starts from.
    pub(crate) fn retained(self) -> Result<Option<Box<EntityRow>>, Error> {
        match self.row {
            ReadRow::Fetched(row) => row.retained(),
            ReadRow::Held(..) => Ok(None),
        }
    }
}

/// The managed values of a struct's fields and the framework-owned values
/// beside it, or the fields a draft assigns, written in field order into a
/// row of every field of the entity, each framework-owned field's at its
/// own position. A writer of what a write source carries passes over every
/// field but the key and the framework-owned ones.
#[doc(hidden)]
pub struct FieldWriter<'m> {
    entity: EntityMetadata<'m>,
    kept: Kept,
    /// The explicit version beside a struct, written at its field.
    version: Option<Value>,
    /// The milestone intervals beside a struct, which the row holds apart
    /// from its fields.
    intervals: Option<TemporalIntervals>,
    /// Each attribute's value, or why Parallax cannot store the value it
    /// was given, beside the place its author stated it: a draft's
    /// assignment where it was first made, and a struct's every field at
    /// once, so its fields keep declaration order.
    values: Vec<Option<Written>>,
    /// Each value object's, likewise, which follow every attribute.
    value_objects: Vec<Option<Written>>,
}

/// A field's value, or why Parallax cannot store the value it was given,
/// beside the place its author stated it.
type Written = (u64, Result<FieldValue, ConversionError>);

/// A field its author stated, with its value or why Parallax cannot store
/// the value it was given.
pub(crate) type Stated = (FieldPosition, Result<FieldValue, ConversionError>);

/// The fields a writer keeps.
#[derive(Clone, Copy)]
enum Kept {
    Every,
    /// What a write source carries.
    Source,
}

impl<'m> FieldWriter<'m> {
    /// A writer of every field of `entity`.
    pub(crate) fn all(entity: EntityMetadata<'m>) -> Self {
        Self {
            entity,
            kept: Kept::Every,
            version: None,
            intervals: None,
            values: Vec::new(),
            value_objects: Vec::new(),
        }
    }

    /// The writer writing the framework-owned values beside a struct: its
    /// explicit `version` at the version field, and its milestone's
    /// `intervals` on the row.
    pub(crate) fn owning(
        self,
        version: Option<&Value>,
        intervals: Option<TemporalIntervals>,
    ) -> Self {
        Self {
            version: version.cloned(),
            intervals,
            ..self
        }
    }

    /// A writer of what a write source of `entity` carries: its key fields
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

    /// Passes over a field of type `T` a draft does not hold.
    pub fn skip<T: FieldType>(&mut self) {
        self.push::<T>(|| None);
    }

    /// Writes each framework-owned field next with the value the writer
    /// holds for it, or passes over it where it holds none: an As-Of Axis's
    /// endpoint the row's intervals hold.
    fn pass_owned(&mut self) {
        let version = self.entity.version_field();
        while self
            .entity
            .attributes()
            .nth(self.values.len())
            .is_some_and(|attribute| attribute.framework_owned())
        {
            let field = FieldPosition::new(self.values.len());
            let kept = self.kept();
            let value = (version == Some(field) && kept)
                .then(|| self.version.clone())
                .flatten();
            self.values
                .push(value.map(|value| (0, Ok(FieldValue::Scalar(value)))));
        }
    }

    /// Whether the writer keeps the field it writes next.
    fn kept(&self) -> bool {
        match self.kept {
            Kept::Every => true,
            Kept::Source => {
                let attribute = self.entity.field(FieldPosition::new(self.values.len()));
                attribute.is_primary_key() || attribute.framework_owned()
            }
        }
    }

    fn push<'v, T: FieldType + 'v>(&mut self, value: impl FnOnce() -> Option<(u64, &'v T)>) {
        let encode = |(stated, value)| (stated, T::CODEC.encode(value));
        match T::KIND {
            FieldKind::Scalar(_) => {
                self.pass_owned();
                let encoded = self.kept().then(value).flatten().map(encode);
                self.values.push(encoded);
            }
            FieldKind::ValueObject(_) => {
                let kept = matches!(self.kept, Kept::Every);
                let encoded = kept.then(value).flatten().map(encode);
                self.value_objects.push(encoded);
            }
        }
    }

    /// The row of every field, each value as its declared type spells it;
    /// a write payload stays as stated, since core's admission normalizes
    /// it. A struct a snapshot holds was read or admitted, so each of its
    /// values converts.
    pub(crate) fn row(self) -> EntityRow {
        let intervals = self.intervals;
        self.canonical()
            .collect::<EntityRow>()
            .with_intervals(intervals)
    }

    fn canonical(self) -> impl Iterator<Item = Option<FieldValue>> + use<'m> {
        let entity = self.entity;
        #[expect(
            clippy::expect_used,
            reason = "only a row-owning entity's struct is written"
        )]
        let mapping = entity
            .mapping()
            .expect("a struct is of a row-owning entity");
        self.into_fields().map(move |(field, value)| {
            value
                .and_then(|(_, value)| value.ok())
                .map(|value| mapping.shape(field).canonical(value))
        })
    }

    /// Each field's position and what the writer holds for it, in field
    /// order: every attribute's, then every value object's.
    fn into_fields(mut self) -> impl Iterator<Item = (FieldPosition, Option<Written>)> + use<'m> {
        self.pass_owned();
        let attributes = self.entity.attributes().count();
        let pad = |values: Vec<Option<Written>>, count: usize| {
            values
                .into_iter()
                .chain(std::iter::repeat_with(|| None))
                .take(count)
        };
        let value_objects = self.entity.field_count() - attributes;
        pad(self.values, attributes)
            .chain(pad(self.value_objects, value_objects))
            .enumerate()
            .map(|(position, value)| (FieldPosition::new(position), value))
    }

    /// Each field written, in the order its author stated it.
    pub(crate) fn stated(self) -> Vec<Stated> {
        let mut stated: Vec<_> = self
            .into_fields()
            .filter_map(|(field, value)| value.map(|(stated, value)| (stated, field, value)))
            .collect();
        stated.sort_by_key(|(stated, ..)| *stated);
        stated
            .into_iter()
            .map(|(_, field, value)| (field, value))
            .collect()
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
    subject: FieldPath,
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
    #[must_use]
    pub fn always() -> Self {
        Self::new(Ok(parallax_core::Predicate::Constant(true)))
    }

    /// The predicate selecting no row.
    #[must_use]
    pub fn never() -> Self {
        Self::new(Ok(parallax_core::Predicate::Constant(false)))
    }

    /// The operation on the field at `subject` that `tree` states, or the
    /// refusal of the operand a field's type could not give a managed value.
    pub(crate) fn operation(
        subject: FieldPath,
        tree: Result<parallax_core::Predicate, ConversionError>,
    ) -> Self {
        Self::new(tree.map_err(|refused| OperandRefused { subject, refused }))
    }

    /// The node `node` builds over the predicate `condition` of the scope a
    /// relationship binds, or the refusal of an operand it holds.
    pub(crate) fn related<T>(
        condition: Option<Predicate<T>>,
        node: impl FnOnce(Option<Box<parallax_core::Predicate>>) -> parallax_core::Predicate,
    ) -> Self {
        Self::new(
            condition
                .map(|condition| condition.tree.map(Box::new))
                .transpose()
                .map(node),
        )
    }

    /// The rows both this predicate and `other` select.
    #[must_use]
    pub fn and(self, other: Self) -> Self {
        self.joined(other, conjunction)
    }

    /// The rows this predicate or `other` selects.
    #[must_use]
    pub fn or(self, other: Self) -> Self {
        self.joined(other, disjunction)
    }

    /// The rows this predicate does not select; a row it finds unknown, as
    /// a comparison with a null field is, stays unselected.
    #[must_use]
    #[expect(
        clippy::should_implement_trait,
        reason = "the binding spells negation as a trailing `.not()` and offers no `!`"
    )]
    pub fn not(self) -> Self {
        Self::new(
            self.tree
                .map(|tree| parallax_core::Predicate::Not(Box::new(tree))),
        )
    }

    fn joined(
        self,
        other: Self,
        join: fn(parallax_core::Predicate, parallax_core::Predicate) -> parallax_core::Predicate,
    ) -> Self {
        Self::new(
            self.tree
                .and_then(|left| other.tree.map(|right| join(left, right))),
        )
    }

    /// The canonical tree, or the refusal of the operand it could not hold.
    fn into_tree(self) -> Result<parallax_core::Predicate, Error> {
        self.tree.map_err(|OperandRefused { subject, refused }| {
            Error::new(
                ErrorKind::Usage,
                "operand-invalid",
                format!("{subject} is compared with a value Parallax cannot store: {refused}"),
            )
        })
    }
}

/// The conjunction of `left` and `right`, one `and` over both operands'
/// conjuncts. A disjunction among them is grouped, so the method chain's
/// order is the order the statement evaluates in.
fn conjunction(
    left: parallax_core::Predicate,
    right: parallax_core::Predicate,
) -> parallax_core::Predicate {
    use parallax_core::Predicate::{And, Group, Or};
    And([left, right]
        .into_iter()
        .flat_map(|operand| match operand {
            And(operands) => operands,
            Or(operands) => vec![Group(Box::new(Or(operands)))],
            operand => vec![operand],
        })
        .collect())
}

/// The disjunction of `left` and `right`, one `or` over both operands'
/// disjuncts.
fn disjunction(
    left: parallax_core::Predicate,
    right: parallax_core::Predicate,
) -> parallax_core::Predicate {
    use parallax_core::Predicate::Or;
    Or([left, right]
        .into_iter()
        .flat_map(|operand| match operand {
            Or(operands) => operands,
            operand => vec![operand],
        })
        .collect())
}

/// What `include_for` takes: a closure from the field tokens of the subtype
/// `U` to an Include Path over it.
pub trait IncludePathFrom<U: Entity>: FnOnce(&U::Fields<U>) -> Self::Path {
    type Path: Into<TypedIncludePath<U>>;
}

impl<U: Entity, F, P> IncludePathFrom<U> for F
where
    F: FnOnce(&U::Fields<U>) -> P,
    P: Into<TypedIncludePath<U>>,
{
    type Path = P;
}

/// A Typed query over the entity `T`, which reads its structs. `V` says
/// whether the query selects Valid Time, which a read of a bitemporal entity
/// must before it reads.
pub struct TypedQuery<T, V = ValidTimeSelected> {
    predicate: Predicate<T>,
    order_by: Vec<parallax_core::SortKey>,
    limit: Option<u64>,
    includes: Vec<IncludePath>,
    temporal: TemporalSelections<Timestamp>,
    pinned: Option<TemporalPin>,
    selection: PhantomData<fn() -> V>,
}

/// The state of a Typed query that selects Valid Time where its entity
/// declares it, which a reader reads.
pub struct ValidTimeSelected;

/// The state of a Typed query over a bitemporal entity that selects no
/// Valid Time yet, which no reader reads.
pub struct NeedsValidTime;

impl<T, V> TypedQuery<T, V> {
    pub(crate) fn new(predicate: Predicate<T>) -> Self {
        Self {
            predicate,
            order_by: Vec::new(),
            limit: None,
            includes: Vec::new(),
            temporal: TemporalSelections::default(),
            pinned: None,
            selection: PhantomData,
        }
    }

    /// The same query in the Valid-Time state `W`.
    fn selected<W>(self, temporal: TemporalSelections<Timestamp>) -> TypedQuery<T, W> {
        TypedQuery {
            predicate: self.predicate,
            order_by: self.order_by,
            limit: self.limit,
            includes: self.includes,
            temporal,
            pinned: self.pinned,
            selection: PhantomData,
        }
    }
}

/// What a read selects on one dimension: [`AsOf`] an instant, [`Latest`],
/// every milestone overlapping `start..end`, which excludes its end, or
/// [`History`].
#[diagnostic::on_unimplemented(
    message = "`{Self}` is no Temporal Selection",
    label = "not a selection of one dimension",
    note = "a dimension takes `AsOf(instant)`, `Latest`, `start..end` or `History`: a range \
            names both its bounds and excludes its end"
)]
pub trait TemporalSelection: temporal_selection::Sealed {
    #[doc(hidden)]
    fn selection(self) -> parallax_core::TemporalSelection<Timestamp>;
}

mod temporal_selection {
    pub trait Sealed {}
}

/// The milestone whose interval holds the instant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AsOf(pub Timestamp);

/// The milestone that is current: the one whose interval is still open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Latest;

/// Every milestone, whatever its interval.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct History;

impl temporal_selection::Sealed for AsOf {}
impl temporal_selection::Sealed for Latest {}
impl temporal_selection::Sealed for std::ops::Range<Timestamp> {}
impl temporal_selection::Sealed for History {}

impl TemporalSelection for AsOf {
    fn selection(self) -> parallax_core::TemporalSelection<Timestamp> {
        parallax_core::TemporalSelection::AsOf(self.0)
    }
}

impl TemporalSelection for Latest {
    fn selection(self) -> parallax_core::TemporalSelection<Timestamp> {
        parallax_core::TemporalSelection::Latest
    }
}

/// Every milestone whose interval overlaps the window from `start` up to
/// and excluding `end`. A window whose start is not before its end is
/// refused when the read is awaited.
impl TemporalSelection for std::ops::Range<Timestamp> {
    fn selection(self) -> parallax_core::TemporalSelection<Timestamp> {
        parallax_core::TemporalSelection::Range(self.start, self.end)
    }
}

impl TemporalSelection for History {
    fn selection(self) -> parallax_core::TemporalSelection<Timestamp> {
        parallax_core::TemporalSelection::History
    }
}

impl<T: Entity, V> TypedQuery<T, V>
where
    T::FrameworkOwned: Temporal,
{
    /// The query reading each object's milestones that `selection` selects
    /// in Transaction Time, in place of any it selected there. A query that
    /// selects none reads the latest. A range or [`History`] reads every
    /// milestone it selects as a root of its own, in the Continuation
    /// Order, and includes nothing.
    #[must_use]
    pub fn tx_time(self, selection: impl TemporalSelection) -> Self {
        let temporal = TemporalSelections {
            tx: Some(selection.selection()),
            ..self.temporal
        };
        self.selected(temporal)
    }

    /// The query reading where `pin` stood, a pin another read reports, on
    /// every dimension the entity declares, in place of every selection it
    /// held: the latest on one the pin does not hold.
    #[must_use]
    pub fn at_pin(self, pin: TemporalPin) -> TypedQuery<T> {
        let mut pinned = self.selected(TemporalSelections::default());
        pinned.pinned = Some(pin);
        pinned
    }
}

impl<T: Entity, V> TypedQuery<T, V>
where
    T::FrameworkOwned: Bitemporal,
{
    /// The query reading each object's milestones that `selection` selects
    /// in Valid Time, in place of any it selected there.
    #[must_use]
    pub fn valid_time(self, selection: impl TemporalSelection) -> TypedQuery<T> {
        let temporal = TemporalSelections {
            valid: Some(selection.selection()),
            ..self.temporal
        };
        self.selected(temporal)
    }
}

impl<T: Entity, V> TypedQuery<T, V> {
    /// The query ordered by the Sort Keys `keys` builds from the field
    /// tokens, most significant first, in place of any ordering it held.
    /// No key is added to break a tie.
    #[must_use]
    pub fn order_by<K: IntoSortKeys<T>>(self, keys: impl FnOnce(&T::Fields<T>) -> K) -> Self {
        Self {
            order_by: keys(T::FIELDS).into_sort_keys(),
            ..self
        }
    }

    /// The query that also fetches what the Include Path `path` builds from
    /// the field tokens reaches, beside every path included before.
    #[must_use]
    pub fn include<P: Into<TypedIncludePath<T>>>(
        self,
        path: impl FnOnce(&T::Fields<T>) -> P,
    ) -> Self {
        let mut includes = self.includes;
        includes.push(path(T::FIELDS).into().into_path());
        Self { includes, ..self }
    }

    /// The query that also fetches what the Include Path `path` builds from
    /// the field tokens of the subtype `U` reaches, from the roots that are
    /// a `U` alone.
    #[must_use]
    pub fn include_for<U: IsA<T>>(self, path: impl IncludePathFrom<U>) -> Self {
        let mut guarded = path(U::FIELDS).into().into_path();
        guarded.applies_to = Some(SubtypeSelection {
            alternatives: vec![U::IDENTITY.to_string()],
        });
        let mut includes = self.includes;
        includes.push(guarded);
        Self { includes, ..self }
    }

    /// The query returning at most `count` rows, in place of any cap it
    /// held. A cap of zero is refused when the read is awaited.
    #[must_use]
    pub fn limit(self, count: u64) -> Self {
        Self {
            limit: Some(count),
            ..self
        }
    }
}

/// A Wire query over the entity it names, which reads its rows.
///
/// Behind the `serde` feature it also deserializes from a query document,
/// the canonical Object Query a serving request carries, and serializes to
/// one where it was read from one or resolved by
/// `ModelSelection::wire_query`.
#[derive(Debug, Clone)]
pub struct WireQuery {
    entity: String,
    query: ObjectQuery,
    /// Whether the query was authored by its methods, and so reads the
    /// latest in Transaction Time where it selects none, or is a canonical
    /// document, which names every selection itself.
    fluent: bool,
    pinned: Option<TemporalPin>,
}

impl WireQuery {
    /// The canonical document of `query` over `entity`.
    #[cfg(feature = "serde")]
    pub(crate) fn document(entity: String, query: ObjectQuery) -> Self {
        Self {
            entity,
            query,
            fluent: false,
            pinned: None,
        }
    }

    /// The target and the query of a query that names every selection
    /// itself; none for one whose defaults its entity decides.
    #[cfg(feature = "serde")]
    pub(crate) fn stated(&self) -> Option<(&str, &ObjectQuery)> {
        (!self.fluent && self.pinned.is_none()).then_some((&self.entity, &self.query))
    }

    fn filtered(self, predicate: parallax_core::Predicate) -> Self {
        Self {
            query: ObjectQuery {
                predicate,
                ..self.query
            },
            ..self
        }
    }

    /// The query with the Temporal Selection `selection` on one dimension,
    /// as `set` places it, in place of any it held there.
    fn selecting(
        self,
        selection: impl TemporalSelection,
        set: impl FnOnce(
            &mut TemporalSelections<ScalarInput>,
            parallax_core::TemporalSelection<ScalarInput>,
        ),
    ) -> Self {
        let mut temporal = self.query.temporal.clone();
        set(
            &mut temporal,
            selection
                .selection()
                .map(|instant| ScalarInput::Value(Value::Timestamp(instant))),
        );
        Self {
            query: ObjectQuery {
                temporal,
                ..self.query
            },
            ..self
        }
    }
}

impl Wire {
    /// Every row of the entity the name `entity` spells, such as
    /// `sales.Order`, or `Order` where one namespace declares it.
    #[must_use]
    pub fn query(entity: impl Into<String>) -> WireQuery {
        WireQuery {
            entity: entity.into(),
            query: ObjectQuery::filtered(parallax_core::Predicate::Constant(true)),
            fluent: true,
            pinned: None,
        }
    }
}

impl WireQuery {
    /// The rows whose field `field` equals `value`, in place of any
    /// condition the query held.
    #[must_use]
    pub fn eq(self, field: impl Into<String>, value: impl Into<Value>) -> Self {
        self.filtered(parallax_core::Predicate::Compare {
            operator: Comparison::Eq,
            subject: FieldPath::named(field),
            operand: ScalarInput::Value(value.into()),
        })
    }

    /// The rows whose field `field` equals one of `values`, none where it is
    /// empty, in place of any condition the query held.
    #[must_use]
    pub fn is_in<V: Into<Value>>(
        self,
        field: impl Into<String>,
        values: impl IntoIterator<Item = V>,
    ) -> Self {
        self.filtered(parallax_core::Predicate::Membership {
            subject: FieldPath::named(field),
            operands: values
                .into_iter()
                .map(|value| ScalarInput::Value(value.into()))
                .collect(),
            negated: false,
        })
    }

    /// The rows of each object's milestones that `selection` selects in
    /// Valid Time, in place of any it selected there; refused when the read
    /// is awaited where the entity declares no Valid Time.
    #[must_use]
    pub fn valid_time(self, selection: impl TemporalSelection) -> Self {
        self.selecting(selection, |temporal, selection| {
            temporal.valid = Some(selection);
        })
    }

    /// The rows of each object's milestones that `selection` selects in
    /// Transaction Time, in place of any it selected there; refused when
    /// the read is awaited where the entity is not temporal. A query of a
    /// temporal entity that selects none reads the latest.
    #[must_use]
    pub fn tx_time(self, selection: impl TemporalSelection) -> Self {
        self.selecting(selection, |temporal, selection| {
            temporal.tx = Some(selection);
        })
    }

    /// The rows where `pin` stood on every dimension the entity declares,
    /// in place of every selection the query held: the latest on one the
    /// pin does not hold. Refused when the read is awaited where the entity
    /// is not temporal.
    #[must_use]
    pub fn at_pin(self, pin: TemporalPin) -> Self {
        Self {
            query: ObjectQuery {
                temporal: TemporalSelections::default(),
                ..self.query
            },
            pinned: Some(pin),
            ..self
        }
    }
}

pub(crate) mod sealed {
    use super::{
        EntityMetadata, ModelSelection, ObjectQuery, ReadOperation, ReadPlan, StructIndex,
    };

    /// A query resolved against the model of the selection its read adopted.
    pub trait IntoReadPlan: Sized {
        /// The entity the query is over, and the query its author stated
        /// with the defaults its form reads at.
        fn into_object_query(
            self,
            selection: &ModelSelection<StructIndex>,
        ) -> Result<(EntityMetadata<'_>, ObjectQuery), parallax_core::Error>;

        fn into_read_plan(
            self,
            selection: &ModelSelection<StructIndex>,
        ) -> Result<ReadPlan, parallax_core::Error> {
            let (entity, query) = self.into_object_query(selection)?;
            ReadPlan::new(entity, query)
        }
    }

    /// What a read begins on: a scope, or a transaction's context.
    pub trait ReadSource: Sync {
        /// Refuses an operation inside a lifecycle callback of the same
        /// Database, reporting a transaction's edition.
        fn refuse_reentry(&self) -> Result<(), parallax_core::Error>;

        /// Begins one read operation: a scope's adopts the selection its
        /// root serves now, and a transaction's takes its attempt's. It is
        /// refused inside a lifecycle callback of the same Database.
        fn begin_read(&self) -> Result<ReadOperation<'_>, parallax_core::Error>;
    }
}

/// One read operation: a single read, or a stream still to open. It knows
/// the selection its plans are built and run under, and whose connection
/// they run on. Public only so that the read trait's hidden items can name
/// it; the module is private.
pub enum ReadOperation<'r> {
    /// A scope's, which leases a connection for each plan.
    Standalone(StandaloneRead<StructIndex>),
    /// A transaction's, on its attempt's own connection.
    Transaction(&'r TransactionAttempt<StructIndex>),
}

impl<'r> ReadOperation<'r> {
    fn adopted_selection(&self) -> &AdoptedSelection<StructIndex> {
        match self {
            Self::Standalone(read) => read.adopted_selection(),
            Self::Transaction(attempt) => attempt.adopted_selection(),
        }
    }

    pub(crate) fn edition(&self) -> &ModelEdition {
        self.adopted_selection().edition()
    }

    /// `failure` reporting the operation's edition, unless it already
    /// reports one.
    pub(crate) fn stamped(&self, failure: Error) -> Error {
        self.adopted_selection().stamped(failure)
    }

    /// The plan `plan` builds against the operation's selection. Its refusal
    /// reports the operation's edition.
    pub(crate) fn plan(
        &self,
        plan: impl FnOnce(&ModelSelection<StructIndex>) -> Result<ReadPlan, Error>,
    ) -> Result<ReadPlan, Error> {
        plan(self.adopted_selection().selection()).map_err(|refusal| self.stamped(refusal))
    }

    /// Reads `plan` for `purpose` and publishes what it fetched as `publish`
    /// does. A failure reports the operation's edition.
    async fn read_and_publish<T>(
        &self,
        plan: &ReadPlan,
        purpose: ReadPurpose,
        publish: impl FnOnce(Publisher<'_>, FetchedGraph, ObjectOrigin) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let publish = |fetched, origin| publish(self.publisher(), fetched, origin);
        let published = match self {
            Self::Standalone(read) => read.read(plan, purpose, publish).await,
            Self::Transaction(attempt) => attempt.read(plan, purpose, publish).await,
        };
        published.map_err(|failure| self.stamped(failure))
    }

    /// The stream of what `plan` reads in pages of `size` roots, for `purpose`,
    /// and the plan of its first page.
    pub(crate) fn stream(
        self,
        plan: ReadPlan,
        size: u64,
        purpose: ReadPurpose,
    ) -> Result<(StreamRead<'r, StructIndex>, ReadPlan), Error> {
        match self {
            Self::Standalone(read) => read.stream(plan, size, purpose),
            Self::Transaction(attempt) => attempt.stream(plan, size, purpose),
        }
    }

    fn publisher(&self) -> Publisher<'_> {
        match self {
            Self::Standalone(read) => Publisher {
                root: read.root(),
                selection: read.adopted_selection().selection(),
            },
            Self::Transaction(attempt) => Publisher::of_attempt(attempt),
        }
    }
}

/// What a read takes: a [`TypedQuery`], which reads structs, or a
/// [`WireQuery`], which reads rows.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a query",
    label = "not a query",
    note = "a read takes `Order::filter(..)`, `Order::all()` or a `WireQuery`",
    note = "a read of a bitemporal entity first selects its Valid Time: \
            `.valid_time(AsOf(instant))` or `.valid_time(Latest)`"
)]
pub trait Query: sealed::IntoReadPlan + Send {
    type Target: Representation;
}

impl<T: Entity> sealed::IntoReadPlan for TypedQuery<T> {
    fn into_object_query(
        self,
        selection: &ModelSelection<StructIndex>,
    ) -> Result<(EntityMetadata<'_>, ObjectQuery), Error> {
        let entity = EntityReference::of::<T>().resolve(selection)?;
        let managed = |instant| ScalarInput::Value(Value::Timestamp(instant));
        let pinned = self.pinned.map(|pin| pin.selections(entity));
        let temporal = self.temporal.fluent(entity, pinned).map(managed);
        let query = ObjectQuery {
            predicate: self.predicate.into_tree()?,
            order_by: self.order_by,
            limit: self.limit,
            narrow_to: None,
            includes: self
                .includes
                .into_iter()
                .map(|path| guarded(path, entity))
                .collect(),
            temporal,
        };
        Ok((entity, query))
    }
}

/// `path` without a guard that names the queried `entity` itself, since it
/// starts the path from every root as no guard does. The guard of an entity
/// no concrete subtype is at or below selects nothing and stays, for the
/// read to refuse.
fn guarded(path: IncludePath, entity: EntityMetadata<'_>) -> IncludePath {
    let whole = |guard: &SubtypeSelection| {
        guard.alternatives == [entity.identity().to_string()] && entity.concretes().next().is_some()
    };
    IncludePath {
        applies_to: path.applies_to.filter(|guard| !whole(guard)),
        ..path
    }
}

impl<T: Entity> Query for TypedQuery<T> {
    type Target = T;
}

impl sealed::IntoReadPlan for WireQuery {
    fn into_object_query(
        self,
        selection: &ModelSelection<StructIndex>,
    ) -> Result<(EntityMetadata<'_>, ObjectQuery), Error> {
        let entity = EntityReference::Named(self.entity).resolve(selection)?;
        let managed = |instant| ScalarInput::Value(Value::Timestamp(instant));
        let pinned = self.pinned.map(|pin| pin.selections(entity).map(managed));
        let temporal = if self.fluent || pinned.is_some() {
            self.query.temporal.fluent(entity, pinned)
        } else {
            self.query.temporal
        };
        let query = ObjectQuery {
            temporal,
            ..self.query
        };
        Ok((entity, query))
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

    /// The page of at most `size` roots of `query`, from its first root
    /// unless [`offset`](PageRequest::offset) says otherwise, read when the
    /// request is awaited. The roots follow the query's Sort Keys, then its
    /// primary key ascending, which counts positions totally; a page of no
    /// roots is refused when the request is awaited.
    fn page<Q: Query>(&self, query: Q, size: usize) -> PageRequest<'_, Self, Q>
    where
        Self: Sized,
    {
        PageRequest {
            reader: self,
            query,
            size,
            offset: 0,
        }
    }

    /// The roots `query` selects, delivered page by page in the order a
    /// page follows, each page read only when the stream has handed out
    /// every root of the page before it. Opening the stream reaches no
    /// database. A stream opened in a transaction borrows its context; one
    /// opened on a scope here borrows the scope, and
    /// [`ScopedDatabase::stream`](crate::ScopedDatabase::stream) opens one
    /// that owns it.
    fn stream<'r, Q: Query + 'r>(&'r self, query: Q) -> SnapshotStream<'r, Q::Target>
    where
        Self: Sized,
    {
        SnapshotStream::new(StreamReadSource::Borrowed(self), query)
    }
}

impl<S: sealed::ReadSource> Readable for S {}

/// Reads `query` as one operation of `reader`, its plan delivered as
/// `delivery` says, and publishes what it fetched as `publish` does.
async fn read<S: sealed::ReadSource, Q: Query, T>(
    reader: &S,
    query: Q,
    delivery: impl FnOnce(ReadPlan) -> Result<ReadPlan, Error>,
    publish: impl FnOnce(Publisher<'_>, FetchedGraph, ObjectOrigin) -> Result<T, Error>,
) -> Result<T, Error> {
    let operation = reader.begin_read()?;
    let plan = operation.plan(|selection| query.into_read_plan(selection).and_then(delivery))?;
    operation
        .read_and_publish(&plan, Q::Target::PURPOSE, publish)
        .await
}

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

    /// Every row the query selects, a root whose stored data contradicts
    /// the model as an [`InvalidRoot`](crate::InvalidRoot) in its place
    /// rather than failing the read.
    pub fn checked(self) -> FindChecked<'r, S, Q> {
        FindChecked(self)
    }

    async fn snapshot(self) -> Result<Snapshot<Q::Target>, Error> {
        read(self.reader, self.query, Ok, Snapshot::publish).await
    }

    /// What `publish` makes of the one root the query selects, if any: the
    /// read refuses several before it fetches anything the roots include.
    async fn at_most_one<T>(
        self,
        publish: impl FnOnce(Option<Node<Q::Target>>) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let delivery = |plan: ReadPlan| Ok(plan.at_most_one());
        read(
            self.reader,
            self.query,
            delivery,
            |publisher, fetched, origin| {
                Snapshot::publish(publisher, fetched, origin)
                    .and_then(|snapshot| publish(snapshot.first()))
            },
        )
        .await
    }
}

impl<'r, S: sealed::ReadSource, Q: Query + 'r> IntoFuture for Find<'r, S, Q> {
    type Output = Result<Snapshot<Q::Target>, Error>;
    type IntoFuture = Pending<'r, Snapshot<Q::Target>>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(self.snapshot())
    }
}

/// A read of every row, invalid roots in place, not yet sent.
#[must_use = "a read runs only when it is awaited"]
pub struct FindChecked<'r, S, Q>(Find<'r, S, Q>);

impl<'r, S: sealed::ReadSource, Q: Query + 'r> IntoFuture for FindChecked<'r, S, Q> {
    type Output = Result<CheckedSnapshot<Q::Target>, Error>;
    type IntoFuture = Pending<'r, CheckedSnapshot<Q::Target>>;

    fn into_future(self) -> Self::IntoFuture {
        let Find { reader, query } = self.0;
        Box::pin(read(reader, query, Ok, CheckedSnapshot::publish))
    }
}

/// A read of exactly one row, not yet sent.
#[must_use = "a read runs only when it is awaited"]
pub struct FindOne<'r, S, Q>(Find<'r, S, Q>);

impl<'r, S: sealed::ReadSource, Q: Query + 'r> IntoFuture for FindOne<'r, S, Q> {
    type Output = Result<Node<Q::Target>, Error>;
    type IntoFuture = Pending<'r, Node<Q::Target>>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(self.0.at_most_one(|root| {
            root.ok_or_else(|| {
                Error::new(
                    ErrorKind::NoResult,
                    "no-result-found",
                    "the query selected no row where it asked for one",
                )
            })
        }))
    }
}

/// A read of at most one row, not yet sent.
#[must_use = "a read runs only when it is awaited"]
pub struct FindOptional<'r, S, Q>(Find<'r, S, Q>);

impl<'r, S: sealed::ReadSource, Q: Query + 'r> IntoFuture for FindOptional<'r, S, Q> {
    type Output = Result<Option<Node<Q::Target>>, Error>;
    type IntoFuture = Pending<'r, Option<Node<Q::Target>>>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(self.0.at_most_one(Ok))
    }
}

/// A page not yet read, which awaiting runs.
#[must_use = "a read runs only when it is awaited"]
pub struct PageRequest<'r, S, Q> {
    reader: &'r S,
    query: Q,
    size: usize,
    offset: usize,
}

impl<S, Q> PageRequest<'_, S, Q> {
    /// The page starting after the first `count` roots, in place of any
    /// offset it held.
    pub fn offset(self, count: usize) -> Self {
        Self {
            offset: count,
            ..self
        }
    }
}

impl<'r, S: sealed::ReadSource, Q: Query + 'r> PageRequest<'r, S, Q> {
    /// The page, a root whose stored data contradicts the model as an
    /// [`InvalidRoot`](crate::InvalidRoot) in its place rather than failing
    /// the read. The offset counts invalid roots as it counts the others.
    pub fn checked(self) -> PageCheckedRequest<'r, S, Q> {
        PageCheckedRequest(self)
    }

    /// The page read, published as `publish` does.
    fn read<T: 'r>(
        self,
        publish: impl FnOnce(Publisher<'_>, FetchedGraph, ObjectOrigin) -> Result<T, Error> + Send + 'r,
    ) -> Pending<'r, T> {
        let Self {
            reader,
            query,
            size,
            offset,
        } = self;
        let count = |count: usize| u64::try_from(count).unwrap_or(u64::MAX);
        let delivery = move |plan: ReadPlan| plan.paged(count(size), count(offset));
        Box::pin(read(reader, query, delivery, publish))
    }
}

impl<'r, S: sealed::ReadSource, Q: Query + 'r> IntoFuture for PageRequest<'r, S, Q> {
    type Output = Result<SnapshotPage<Q::Target>, Error>;
    type IntoFuture = Pending<'r, SnapshotPage<Q::Target>>;

    fn into_future(self) -> Self::IntoFuture {
        self.read(SnapshotPage::publish)
    }
}

/// A page not yet read, invalid roots in place, which awaiting runs.
#[must_use = "a read runs only when it is awaited"]
pub struct PageCheckedRequest<'r, S, Q>(PageRequest<'r, S, Q>);

impl<'r, S: sealed::ReadSource, Q: Query + 'r> IntoFuture for PageCheckedRequest<'r, S, Q> {
    type Output = Result<CheckedSnapshotPage<Q::Target>, Error>;
    type IntoFuture = Pending<'r, CheckedSnapshotPage<Q::Target>>;

    fn into_future(self) -> Self::IntoFuture {
        self.0.read(CheckedSnapshotPage::publish)
    }
}
