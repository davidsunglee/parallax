//! What a writable transaction's verbs take, and the handles an insertion
//! answers.

use std::fmt;
use std::future::{Future, IntoFuture};
use std::marker::PhantomData;
use std::mem;
use std::ops::Deref;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use parallax_core::{
    Assignments, AuthoredPayload, EntityMetadata, EntityRow, Error, ErrorKind, ModelSelection,
    StatedKey, StatedRevision, Timestamp, Value, Version, WireFieldInput, WireInputs,
    WireValueObjectInput, WriteEvidence, WriteIntent, WriteSource,
};

use crate::Pending;
use crate::database::{EntityReference, TransactionContext};
use crate::edited::Edited;
use crate::entity::Entity;
use crate::family::ConcreteEntity;
use crate::field_type::{CarriedScalar, FieldType, KeyFieldType};
use crate::framework_owned::{Bitemporal, FrameworkOwned, Nontemporal, Temporal, framework_owned};
use crate::key_generation::Sequenced;
use crate::read::FieldWriter;
use crate::read::sealed::ReadSource;
use crate::snapshot::{Node, Representation, TypedObject, Wire, WireObject};
use crate::typed_model::StructIndex;

/// One editable field of a draft: unassigned until `set`, which records
/// the value it is handed, null included, and when the field was first
/// assigned.
///
/// The value is shared rather than cloned by a further edit of an edited
/// value, so a field's type need not be `Clone`.
pub struct Assignment<T>(Option<(u64, Arc<T>)>);

/// The process-wide sequence an assignment's place is drawn from, so a
/// draft's assignments sort into the order their author stated them, which
/// the fields' declaration order does not keep.
static STATED: AtomicU64 = AtomicU64::new(0);

impl<T> Assignment<T> {
    /// Assigns `value` to the field. A later `set` replaces its value and
    /// keeps the place it was first assigned.
    pub fn set(&mut self, value: impl Assignable<T>) {
        let stated = self.0.as_ref().map_or_else(
            || STATED.fetch_add(1, Ordering::Relaxed),
            |(stated, _)| *stated,
        );
        self.0 = Some((stated, Arc::new(value.into_field())));
    }

    pub(crate) fn value(&self) -> Option<(u64, &T)> {
        self.0.as_ref().map(|(stated, value)| (*stated, &**value))
    }
}

impl<T> Clone for Assignment<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<T> Default for Assignment<T> {
    fn default() -> Self {
        Self(None)
    }
}

mod sealed {
    pub trait Assignable<T> {}

    pub trait InsertPayload {}

    pub trait IntoWriteLicense {}
}

/// What a field of type `T` can be assigned: a `T`, a value a `T` is built
/// from, such as a `&str` for a `String`, and for an optional scalar field
/// the value it holds, so that `note.set("gift")` assigns `Some("gift")`.
pub trait Assignable<T>: sealed::Assignable<T> {
    #[doc(hidden)]
    fn into_field(self) -> T;
}

impl<T> sealed::Assignable<T> for T {}

impl<T> Assignable<T> for T {
    fn into_field(self) -> T {
        self
    }
}

impl<S: CarriedScalar> sealed::Assignable<Option<S>> for S {}

impl<S: CarriedScalar> Assignable<Option<S>> for S {
    fn into_field(self) -> Option<S> {
        Some(self)
    }
}

impl sealed::Assignable<String> for &str {}

impl Assignable<String> for &str {
    fn into_field(self) -> String {
        self.to_owned()
    }
}

impl sealed::Assignable<Option<String>> for &str {}

impl Assignable<Option<String>> for &str {
    fn into_field(self) -> Option<String> {
        Some(self.to_owned())
    }
}

/// The fields an edit of a Wire node assigns, by canonical name.
#[derive(Debug, Clone, Default)]
pub struct WireDraft(WireInputs);

impl WireDraft {
    /// Assigns `value` to the field named `field`, a value object's whole,
    /// which replaces every key its stored document holds. A later `set` of
    /// the same field replaces its value and keeps the place it was first
    /// assigned.
    pub fn set(&mut self, field: impl Into<String>, value: impl Into<WireFieldInput>) {
        self.0 = mem::take(&mut self.0).set(field, value);
    }

    /// Assigns each field of `fields` as [`set`](Self::set) does, in the
    /// order `fields` holds them.
    pub fn set_all(&mut self, fields: WireInputs) {
        self.0 = mem::take(&mut self.0).set_all(fields);
    }

    pub(crate) fn into_fields(self) -> WireInputs {
        self.0
    }
}

/// The drafts of an edit and of those it was derived through. Public only so
/// that [`Representation`]'s hidden items can name it; the module is
/// private.
#[derive(Clone)]
pub struct Drafts<D> {
    earlier: Vec<D>,
    last: D,
}

impl<D: Default> Drafts<D> {
    pub(crate) fn of(assign: impl FnOnce(&mut D)) -> Self {
        let mut last = D::default();
        assign(&mut last);
        Self {
            earlier: Vec::new(),
            last,
        }
    }

    /// These drafts and that of a further edit, which `assign` fills. It
    /// starts empty, so it cannot take back what an earlier one assigned.
    pub(crate) fn then(self, assign: impl FnOnce(&mut D)) -> Self {
        let mut earlier = self.earlier;
        earlier.push(self.last);
        Self {
            earlier,
            ..Self::of(assign)
        }
    }

    /// Each draft, in the order the edits were made.
    pub(crate) fn into_iter(self) -> impl Iterator<Item = D> {
        self.earlier.into_iter().chain([self.last])
    }
}

/// A whole object an insertion or a replacement takes: its entity's
/// canonical name and each field's name and value. A nullable field it
/// omits is written null.
#[derive(Debug, Clone)]
pub struct WireObjectInput {
    entity: String,
    fields: WireInputs,
}

impl WireObjectInput {
    /// This object with `value` stated for the field named `field`, as
    /// [`WireInputs::set`] states it.
    #[must_use]
    pub fn set(self, field: impl Into<String>, value: impl Into<WireFieldInput>) -> Self {
        Self {
            fields: self.fields.set(field, value),
            ..self
        }
    }

    /// This object with each field of `fields` stated as
    /// [`set`](Self::set) states it.
    #[must_use]
    pub fn set_all(self, fields: WireInputs) -> Self {
        Self {
            fields: self.fields.set_all(fields),
            ..self
        }
    }
}

impl Wire {
    /// An object of the entity of the canonical name `entity`, stating no
    /// field yet.
    #[must_use]
    pub fn object(entity: impl Into<String>) -> WireObjectInput {
        WireObjectInput {
            entity: entity.into(),
            fields: WireInputs::default(),
        }
    }

    /// A value object's fields, stating none yet, which an object or
    /// another value object states for a field of its own.
    #[must_use]
    pub fn value_object() -> WireValueObjectInput {
        WireValueObjectInput::default()
    }
}

/// What `insert` takes: a struct, or a [`WireObjectInput`].
pub trait InsertPayload: sealed::InsertPayload + Send {
    /// The representation of the object the insertion answers.
    type Target: Representation;

    /// The state the insertion starts in: [`NeedsValidFrom`] for a struct
    /// of a bitemporal entity, and [`ValidFromStated`] for any other struct
    /// and for a Wire object input, whose window is judged when it is
    /// awaited.
    type Start;

    #[doc(hidden)]
    fn entity<'s>(
        &self,
        selection: &'s ModelSelection<StructIndex>,
    ) -> Result<EntityMetadata<'s>, Error>;

    /// The fields the insertion states, which a Wire object input hands
    /// over.
    #[doc(hidden)]
    fn payload(&mut self, entity: EntityMetadata<'_>) -> AuthoredPayload;

    /// What the inserted object holds, given the row the insertion opened.
    #[doc(hidden)]
    fn inserted(
        self,
        entity: EntityMetadata<'_>,
        opened: EntityRow,
    ) -> Result<<Self::Target as Representation>::SnapshotObject, Error>;
}

impl<T: ConcreteEntity> sealed::InsertPayload for T {}

impl<T: ConcreteEntity> InsertPayload for T {
    type Target = T;
    type Start = <T::FrameworkOwned as FrameworkOwned>::ValidFromState;

    fn entity<'s>(
        &self,
        selection: &'s ModelSelection<StructIndex>,
    ) -> Result<EntityMetadata<'s>, Error> {
        EntityReference::of::<T>().resolve(selection)
    }

    fn payload(&mut self, entity: EntityMetadata<'_>) -> AuthoredPayload {
        let mut writer = FieldWriter::all(entity);
        self.encode(&mut writer);
        AuthoredPayload::Typed(writer.stated())
    }

    fn inserted(
        self,
        entity: EntityMetadata<'_>,
        opened: EntityRow,
    ) -> Result<TypedObject<T>, Error> {
        framework_owned(entity, &opened)
            .map(|framework_owned| TypedObject::inserted(self, framework_owned))
    }
}

impl sealed::InsertPayload for WireObjectInput {}

impl InsertPayload for WireObjectInput {
    type Target = Wire;
    type Start = ValidFromStated;

    fn entity<'s>(
        &self,
        selection: &'s ModelSelection<StructIndex>,
    ) -> Result<EntityMetadata<'s>, Error> {
        EntityReference::Named(self.entity.clone()).resolve(selection)
    }

    fn payload(&mut self, _: EntityMetadata<'_>) -> AuthoredPayload {
        AuthoredPayload::Wire(std::mem::take(&mut self.fields))
    }

    fn inserted(self, _: EntityMetadata<'_>, opened: EntityRow) -> Result<EntityRow, Error> {
        Ok(opened)
    }
}

/// What `delete` and `terminate` take: an object this attempt read, a
/// [`Node`], or one it inserted, an [`Inserted`], each by reference, or a
/// [`StatedTarget`].
pub trait IntoWriteLicense: sealed::IntoWriteLicense {
    /// The representation of the object.
    type Target: Representation;

    /// The state a write of the object starts in: [`NeedsValidFrom`] for a
    /// stated target of a bitemporal entity's struct, which states its own
    /// Valid-Time start, and [`ValidFromStated`] for any other.
    type Start;

    #[doc(hidden)]
    fn into_license(self) -> WriteLicense<Self::Target>;
}

impl<R: Representation> sealed::IntoWriteLicense for &Node<R> {}

impl<R: Representation> IntoWriteLicense for &Node<R> {
    type Target = R;
    type Start = ValidFromStated;

    fn into_license(self) -> WriteLicense<R> {
        WriteLicense::SourceBacked(self.clone())
    }
}

impl<R: Representation> sealed::IntoWriteLicense for &Inserted<R> {}

impl<R: Representation> IntoWriteLicense for &Inserted<R> {
    type Target = R;
    type Start = ValidFromStated;

    fn into_license(self) -> WriteLicense<R> {
        WriteLicense::SourceBacked(self.0.clone())
    }
}

impl<R: Representation, S> sealed::IntoWriteLicense for StatedTarget<R, S> {}

impl<R: Representation, S> IntoWriteLicense for StatedTarget<R, S> {
    type Target = R;
    type Start = S;

    fn into_license(self) -> WriteLicense<R> {
        self.license()
    }
}

/// What licenses a write of an existing object, held until the write is
/// awaited. Public only so that [`IntoWriteLicense`]'s hidden item can name
/// it; the module is private.
pub enum WriteLicense<R: Representation> {
    /// An object a read or an insertion of the attempt published.
    SourceBacked(Node<R>),
    /// An object its caller addresses under the revision it states.
    CallerConditioned(StatedTarget<R>),
}

impl<R: Representation> WriteLicense<R> {
    /// Admits a write under this license on `context`'s attempt, doing what
    /// `intent` says to the object the license addresses over the
    /// Valid-Time `window` the request states.
    async fn write(
        self,
        context: &TransactionContext,
        window: Window,
        intent: WriteIntent<'_>,
    ) -> Result<(), Error> {
        match self {
            Self::SourceBacked(node) => {
                let carried = node.source();
                let pin = node.source_pin(&carried);
                let source =
                    WriteSource::new(node.root(), node.origin(), node.entity(), &carried, pin);
                context
                    .attempt()
                    .write(WriteEvidence::Source(source), window, intent)
                    .await
            }
            Self::CallerConditioned(StatedTarget {
                entity,
                key,
                revision,
                ..
            }) => {
                let entity = entity.resolve(context.attempt().adopted_selection().selection())?;
                let evidence = WriteEvidence::Stated {
                    entity,
                    key,
                    revision,
                };
                context.attempt().write(evidence, window, intent).await
            }
        }
    }
}

/// An object its caller addresses by key under the revision it last
/// observed, its version or its current milestone's Transaction-Time
/// start, which this transaction need not have read: what `edit` and
/// `with` build a write from, and what `delete` and `terminate` take. `S`
/// is the state a write of it starts in, [`NeedsValidFrom`] for a
/// bitemporal entity's struct.
pub struct StatedTarget<R: Representation, S = ValidFromStated> {
    entity: EntityReference,
    key: StatedKey,
    revision: StatedRevision,
    representation: PhantomData<fn() -> (R, S)>,
}

impl<T: ConcreteEntity, S> StatedTarget<T, S> {
    /// The object of `T` whose key is `key`, under `revision`.
    pub(crate) fn typed<K: KeyFieldType>(key: &K, revision: StatedRevision) -> Self {
        Self {
            entity: EntityReference::of::<T>(),
            key: StatedKey::Typed(K::CODEC.encode_scalar(key)),
            revision,
            representation: PhantomData,
        }
    }
}

impl<R: Representation, S> StatedTarget<R, S> {
    /// The license a write of the object takes, which no longer needs its
    /// state.
    fn license(self) -> WriteLicense<R> {
        WriteLicense::CallerConditioned(StatedTarget {
            entity: self.entity,
            key: self.key,
            revision: self.revision,
            representation: PhantomData,
        })
    }

    /// An edit of the object: what `assign` assigns to a draft, which
    /// `amend` writes, and `replace` writes with every field the draft
    /// leaves unassigned reset.
    pub fn edit(self, assign: impl FnOnce(&mut R::Draft)) -> Edit<R, S> {
        Edit::drafted(self.license(), Drafts::of(assign))
    }

    /// A replacement of the object by `row`, a struct or a
    /// [`WireObjectInput`] of its entity, which states its whole writable state.
    pub fn with<P: InsertPayload<Target = R> + 'static>(self, mut row: P) -> Replacement<R, S> {
        Replacement {
            license: self.license(),
            row: Box::new(move |selection, entity| {
                let stated = row.entity(selection)?;
                if stated.identity() != entity.identity() {
                    return Err(Error::new(
                        ErrorKind::Usage,
                        "write-instruction-invalid",
                        format!(
                            "a replacement of the {} states a row of the {}",
                            entity.identity(),
                            stated.identity()
                        ),
                    ));
                }
                Ok(row.payload(entity))
            }),
            state: PhantomData,
        }
    }
}

/// The key of the object a Wire stated target addresses.
#[derive(Debug, Clone)]
pub struct WireKey(Value);

impl<V: Into<Value>> From<V> for WireKey {
    fn from(value: V) -> Self {
        Self(value.into())
    }
}

impl Wire {
    /// The object of the entity of the canonical name `entity` whose key is
    /// `key`, under the `version` its caller last observed.
    #[must_use]
    pub fn if_version(
        entity: impl Into<String>,
        key: impl Into<WireKey>,
        version: Version,
    ) -> StatedTarget<Wire> {
        Self::stated(entity.into(), key.into(), StatedRevision::Version(version))
    }

    /// The temporal object of the entity of the canonical name `entity`
    /// whose key is `key`, under the Transaction-Time start `tx_start` its
    /// caller last observed its current milestone at. A write of a
    /// bitemporal object states its `valid_from`, where that milestone is
    /// the one holding it.
    #[must_use]
    pub fn if_tx_start(
        entity: impl Into<String>,
        key: impl Into<WireKey>,
        tx_start: Timestamp,
    ) -> StatedTarget<Wire> {
        Self::stated(entity.into(), key.into(), StatedRevision::TxStart(tx_start))
    }

    fn stated(entity: String, key: WireKey, revision: StatedRevision) -> StatedTarget<Wire> {
        StatedTarget {
            entity: EntityReference::Named(entity),
            key: StatedKey::Wire(key.0),
            revision,
            representation: PhantomData,
        }
    }
}

/// The object an insertion answers, which dereferences to the struct or
/// Wire row it holds, and which carries the authority the insertion
/// granted. A clone carries it too; a copy of the struct does not.
pub struct Inserted<R: Representation>(Node<R>);

impl<R: Representation> Inserted<R> {
    /// The value an edit of the inserted object derives, as [`Node::edit`].
    pub fn edit(&self, assign: impl FnOnce(&mut R::Draft)) -> Edited<R, Self> {
        Edited::new(self.clone(), Drafts::of(assign))
    }

    /// The inserted row's canonical Wire value.
    #[must_use]
    pub fn to_wire(&self) -> WireObject {
        self.0.to_wire()
    }

    pub(crate) fn as_node(&self) -> &Node<R> {
        &self.0
    }

    pub(crate) fn into_node(self) -> Node<R> {
        self.0
    }
}

impl<R: Representation> Deref for Inserted<R> {
    type Target = R::Row;

    fn deref(&self) -> &R::Row {
        &self.0
    }
}

impl<R: Representation> Clone for Inserted<R> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<R: Representation> fmt::Debug for Inserted<R> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

/// The instruction to write what an edit assigns: an edit of a stated
/// target, or what `amend` and `replace` take from an [`Edited`] value. `S`
/// is the state its write starts in, as its stated target's.
pub struct Edit<R: Representation, S = ValidFromStated> {
    license: WriteLicense<R>,
    drafts: Drafts<R::Draft>,
    /// What the drafts assign, where reading an [`Edited`] judged it.
    assignments: Option<Result<Assignments, Error>>,
    state: PhantomData<fn() -> S>,
}

impl<R: Representation, S> Edit<R, S> {
    fn drafted(license: WriteLicense<R>, drafts: Drafts<R::Draft>) -> Self {
        Self::judged(license, drafts, None)
    }

    pub(crate) fn judged(
        license: WriteLicense<R>,
        drafts: Drafts<R::Draft>,
        assignments: Option<Result<Assignments, Error>>,
    ) -> Self {
        Self {
            license,
            drafts,
            assignments,
            state: PhantomData,
        }
    }

    /// The edit once its write states its Valid-Time start.
    fn valid_from_stated(self) -> Edit<R> {
        Edit {
            license: self.license,
            drafts: self.drafts,
            assignments: self.assignments,
            state: PhantomData,
        }
    }
}

/// What `replace` writes: an object's whole writable state, under the
/// license that addresses it. `S` is the state its write starts in, as its
/// stated target's.
pub struct Replacement<R: Representation, S = ValidFromStated> {
    license: WriteLicense<R>,
    /// The payload stating that state, given the entity the license
    /// addresses.
    row: Box<ReplacementRow>,
    state: PhantomData<fn() -> S>,
}

type ReplacementRow = dyn FnOnce(&ModelSelection<StructIndex>, EntityMetadata<'_>) -> Result<AuthoredPayload, Error>
    + Send
    + 'static;

/// An edit replaces with what its draft assigns, and resets every writable
/// field the draft leaves unassigned.
impl<T: ConcreteEntity, S> From<Edit<T, S>> for Replacement<T, S> {
    fn from(edit: Edit<T, S>) -> Self {
        Self::of(edit)
    }
}

impl From<Edit<Wire>> for Replacement<Wire> {
    fn from(edit: Edit<Wire>) -> Self {
        Self::of(edit)
    }
}

impl<R: Representation, S> Replacement<R, S> {
    fn of(
        Edit {
            license, drafts, ..
        }: Edit<R, S>,
    ) -> Self {
        Self {
            license,
            row: Box::new(move |_, entity| Ok(R::payload(drafts, entity))),
            state: PhantomData,
        }
    }
}

/// The Valid-Time start and end a request states.
type Window = (Option<Timestamp>, Option<Timestamp>);

/// The state of an insertion or a stated-target write of a bitemporal
/// entity that states no Valid-Time start yet, which cannot be awaited:
/// give the start with `.valid_from(..)`.
#[derive(Debug, Clone, Copy)]
pub enum NeedsValidFrom {}

/// The state of a request that can be awaited: one that states its
/// Valid-Time start, needs to state none, or is judged when it is awaited,
/// as a Wire request is.
#[derive(Debug, Clone, Copy)]
pub enum ValidFromStated {}

/// An insertion not yet admitted, which awaiting admits once it is
/// [`ValidFromStated`]: an insertion of a bitemporal entity's struct needs
/// its Valid-Time start first.
#[must_use = "a write runs only when it is awaited"]
pub struct Insert<'t, P, S = ValidFromStated> {
    context: &'t TransactionContext,
    payload: P,
    /// The Valid-Time start and end the request states.
    window: Window,
    state: PhantomData<fn() -> S>,
}

impl<'t, P, S> Insert<'t, P, S> {
    fn with(
        self,
        valid_from: Option<Timestamp>,
        until: Option<Timestamp>,
    ) -> Insert<'t, P, ValidFromStated> {
        let (start, end) = self.window;
        Insert {
            context: self.context,
            payload: self.payload,
            window: (valid_from.or(start), until.or(end)),
            state: PhantomData,
        }
    }
}

impl<'t, T: ConcreteEntity> Insert<'t, T, NeedsValidFrom>
where
    T::FrameworkOwned: Bitemporal,
{
    /// The insertion opening the object's Valid Time at `instant`, which
    /// holds until [`until`](Insert::until) or without end.
    pub fn valid_from(self, instant: Timestamp) -> Insert<'t, T, ValidFromStated> {
        self.with(Some(instant), None)
    }
}

impl<T: ConcreteEntity> Insert<'_, T, ValidFromStated>
where
    T::FrameworkOwned: Bitemporal,
{
    /// The insertion ending the object's Valid Time before `instant`,
    /// which follows its start.
    pub fn until(self, instant: Timestamp) -> Self {
        self.with(None, Some(instant))
    }
}

impl Insert<'_, WireObjectInput, ValidFromStated> {
    /// The insertion opening the object's Valid Time at `instant`, which
    /// its entity must declare.
    pub fn valid_from(self, instant: Timestamp) -> Self {
        self.with(Some(instant), None)
    }

    /// The insertion ending the object's Valid Time before `instant`,
    /// which its entity must declare and which follows its start.
    pub fn until(self, instant: Timestamp) -> Self {
        self.with(None, Some(instant))
    }
}

/// An amendment not yet admitted, which awaiting admits once it is
/// [`ValidFromStated`]: a stated target of a bitemporal entity's struct needs
/// its Valid-Time start first.
#[must_use = "a write runs only when it is awaited"]
pub struct Amend<'t, R: Representation, S = ValidFromStated> {
    context: &'t TransactionContext,
    edit: Edit<R, S>,
    window: Window,
}

/// A replacement not yet admitted, which awaiting admits once it is
/// [`ValidFromStated`]: a stated target of a bitemporal entity's struct needs
/// its Valid-Time start first.
#[must_use = "a write runs only when it is awaited"]
pub struct Replace<'t, R: Representation, S = ValidFromStated> {
    context: &'t TransactionContext,
    replacement: Replacement<R, S>,
    window: Window,
}

/// A deletion not yet admitted, which awaiting admits.
#[must_use = "a write runs only when it is awaited"]
pub struct Delete<'t, R: Representation> {
    context: &'t TransactionContext,
    license: WriteLicense<R>,
}

/// A termination not yet admitted, which awaiting admits once it is
/// [`ValidFromStated`]: a stated target of a bitemporal entity's struct needs
/// its Valid-Time start first.
#[must_use = "a write runs only when it is awaited"]
pub struct Terminate<'t, R: Representation, S = ValidFromStated> {
    context: &'t TransactionContext,
    license: WriteLicense<R>,
    window: Window,
    state: PhantomData<fn() -> S>,
}

/// Bounds a write of an existing object's Valid Time: offered on a
/// bitemporal entity's struct once the write is [`ValidFromStated`], and on a
/// Wire write, whose entity the write judges when it is awaited.
macro_rules! valid_time_window {
    ($request:ident) => {
        impl<T: Entity> $request<'_, T>
        where
            T::FrameworkOwned: Bitemporal,
        {
            /// The write ending before `instant`, which follows the
            /// Valid-Time instant it starts at, the one its source stands
            /// at or its `valid_from`, rather than reaching without end.
            pub fn until(mut self, instant: Timestamp) -> Self {
                self.window.1 = Some(instant);
                self
            }
        }

        impl $request<'_, Wire> {
            /// The write starting at `instant`, which only a stated
            /// target's write may state, since a source supplies the start
            /// of the write it backs.
            pub fn valid_from(mut self, instant: Timestamp) -> Self {
                self.window.0 = Some(instant);
                self
            }

            /// The write ending before `instant`, which its entity must
            /// declare Valid Time for and which follows the write's start.
            pub fn until(mut self, instant: Timestamp) -> Self {
                self.window.1 = Some(instant);
                self
            }
        }
    };
}

valid_time_window!(Amend);
valid_time_window!(Replace);
valid_time_window!(Terminate);

impl<'t, T: Entity> Amend<'t, T, NeedsValidFrom>
where
    T::FrameworkOwned: Bitemporal,
{
    /// The stated target's amendment starting at `instant`, inside the
    /// current milestone whose Transaction-Time start its caller states,
    /// and reaching until [`until`](Amend::until) or without end.
    pub fn valid_from(self, instant: Timestamp) -> Amend<'t, T> {
        Amend {
            context: self.context,
            edit: self.edit.valid_from_stated(),
            window: (Some(instant), None),
        }
    }
}

impl<'t, T: Entity> Replace<'t, T, NeedsValidFrom>
where
    T::FrameworkOwned: Bitemporal,
{
    /// The stated target's replacement starting at `instant`, inside the
    /// current milestone whose Transaction-Time start its caller states,
    /// and reaching until [`until`](Replace::until) or without end.
    pub fn valid_from(self, instant: Timestamp) -> Replace<'t, T> {
        let Replacement { license, row, .. } = self.replacement;
        Replace {
            context: self.context,
            replacement: Replacement {
                license,
                row,
                state: PhantomData,
            },
            window: (Some(instant), None),
        }
    }
}

impl<'t, T: Entity> Terminate<'t, T, NeedsValidFrom>
where
    T::FrameworkOwned: Bitemporal,
{
    /// The stated target's termination starting at `instant`, inside the
    /// current milestone whose Transaction-Time start its caller states,
    /// and reaching until [`until`](Terminate::until) or without end.
    pub fn valid_from(self, instant: Timestamp) -> Terminate<'t, T> {
        Terminate {
            context: self.context,
            license: self.license,
            window: (Some(instant), None),
            state: PhantomData,
        }
    }
}

/// A representation that carries non-temporal objects, which `delete`
/// removes: a non-temporal entity's struct, or a Wire row, whose entity the
/// write judges.
#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "`delete` removes a non-temporal object's row, and `{Self}` is temporal",
    label = "an entity with `temporality = transaction_time` or `bitemporal`",
    note = "a temporal object keeps its history: `terminate` ends its current milestone"
)]
pub trait NontemporalRepresentation: Representation {}

impl NontemporalRepresentation for Wire {}

impl<T: Entity> NontemporalRepresentation for T where T::FrameworkOwned: Nontemporal {}

/// A representation that carries temporal objects, which `terminate`
/// ends: a temporal entity's struct, or a Wire row, whose entity the write
/// judges.
#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "`terminate` ends a temporal object's current milestone, and `{Self}` is not \
               temporal",
    label = "an entity without `temporality = transaction_time` or `bitemporal`",
    note = "a non-temporal object's row is removed with `delete`"
)]
pub trait TemporalRepresentation: Representation {}

impl TemporalRepresentation for Wire {}

impl<T: Entity> TemporalRepresentation for T where T::FrameworkOwned: Temporal {}

/// A key of `T`'s key sequence not yet allocated, which awaiting allocates.
#[must_use = "a key is allocated only when it is awaited"]
pub struct NextKey<'t, T> {
    context: &'t TransactionContext,
    entity: PhantomData<fn() -> T>,
}

impl TransactionContext {
    /// Inserts `payload`, a struct or a [`WireObjectInput`], answering the inserted
    /// object. A bitemporal entity's struct is inserted once its Valid-Time
    /// start is given.
    pub fn insert<P: InsertPayload>(&self, payload: P) -> Insert<'_, P, P::Start> {
        Insert {
            context: self,
            payload,
            window: (None, None),
            state: PhantomData,
        }
    }

    /// Writes the fields `edit` assigns to the object it edits: an
    /// [`Edited`] value, or the [`Edit`] of a stated target. A stated
    /// target of a bitemporal entity's struct is written once its
    /// Valid-Time start is given.
    pub fn amend<R: Representation, S>(&self, edit: impl Into<Edit<R, S>>) -> Amend<'_, R, S> {
        Amend {
            context: self,
            edit: edit.into(),
            window: (None, None),
        }
    }

    /// Writes the whole writable state `replacement` states, an edit of an
    /// object or a stated target's [`with`](StatedTarget::with), to the
    /// object it addresses. A stated target of a bitemporal entity's
    /// struct is written once its Valid-Time start is given.
    pub fn replace<R: Representation, S>(
        &self,
        replacement: impl Into<Replacement<R, S>>,
    ) -> Replace<'_, R, S> {
        Replace {
            context: self,
            replacement: replacement.into(),
            window: (None, None),
        }
    }

    /// Deletes the non-temporal object `license` is or addresses.
    pub fn delete<L: IntoWriteLicense>(&self, license: L) -> Delete<'_, L::Target>
    where
        L::Target: NontemporalRepresentation,
    {
        Delete {
            context: self,
            license: license.into_license(),
        }
    }

    /// Ends the current milestone of the temporal object `license` is or
    /// addresses, opening none after it: the object's history stays
    /// readable. A stated target of a bitemporal entity's struct is ended
    /// once its Valid-Time start is given.
    pub fn terminate<L: IntoWriteLicense>(&self, license: L) -> Terminate<'_, L::Target, L::Start>
    where
        L::Target: TemporalRepresentation,
    {
        Terminate {
            context: self,
            license: license.into_license(),
            window: (None, None),
            state: PhantomData,
        }
    }

    /// Allocates a key from `T`'s key sequence ahead of the insert that
    /// states it, answering it as the key field's type. It inserts nothing,
    /// and a key no insert states is never handed out again.
    pub fn next_key<T: Entity>(&self) -> NextKey<'_, T>
    where
        T::KeyGeneration: Sequenced,
    {
        NextKey {
            context: self,
            entity: PhantomData,
        }
    }

    /// Allocates a key of the entity `entity` names ahead of the insert that
    /// states it, as [`next_key`](Self::next_key) does for a struct's entity,
    /// answering a value [`WireObjectInput::set`] takes.
    ///
    /// # Errors
    ///
    /// As the insertion of a [`WireObjectInput`] refuses a name and fails to
    /// allocate a key it omits, or `key-sequence-undeclared` for an entity
    /// whose key declares no key sequence.
    pub async fn next_key_of(&self, entity: impl Into<String>) -> Result<Value, Error> {
        let entity = EntityReference::Named(entity.into());
        stamped(self, allocated(self, entity)).await
    }
}

impl<'t, P: InsertPayload + 't> IntoFuture for Insert<'t, P, ValidFromStated> {
    type Output = Result<Inserted<P::Target>, Error>;
    type IntoFuture = Pending<'t, Inserted<P::Target>>;

    fn into_future(self) -> Self::IntoFuture {
        let Self {
            context,
            mut payload,
            window,
            ..
        } = self;
        stamped(context, async move {
            let attempt = context.attempt();
            let selection = attempt.adopted_selection().selection();
            let entity = payload.entity(selection)?;
            let insertion = attempt.open(entity, window, || payload.payload(entity))?;
            let (opened, origin) = attempt.insert(entity, insertion).await?;
            let object = payload.inserted(entity, opened)?;
            Ok(Inserted(Node::alone(
                context.publisher(),
                entity.id(),
                object,
                origin,
            )))
        })
    }
}

impl<'t, T: Entity> IntoFuture for NextKey<'t, T>
where
    T::KeyGeneration: Sequenced,
{
    type Output = Result<SequenceKey<T>, Error>;
    type IntoFuture = Pending<'t, SequenceKey<T>>;

    fn into_future(self) -> Self::IntoFuture {
        let context = self.context;
        stamped(context, async move {
            let key = allocated(context, EntityReference::of::<T>()).await?;
            let codec = SequenceKey::<T>::CODEC;
            Ok(codec.decode_scalar(key).unwrap_or_else(|_| unreachable!()))
        })
    }
}

async fn allocated(
    context: &TransactionContext,
    reference: EntityReference,
) -> Result<Value, Error> {
    let attempt = context.attempt();
    let entity = reference.resolve(attempt.adopted_selection().selection())?;
    attempt.next_key(entity).await
}

/// The type of `T`'s key, which its key sequence allocates.
type SequenceKey<T> = <<T as Entity>::KeyGeneration as Sequenced>::Key;

impl<'t, R: Representation> IntoFuture for Amend<'t, R> {
    type Output = Result<(), Error>;
    type IntoFuture = Pending<'t, ()>;

    fn into_future(self) -> Self::IntoFuture {
        let Edit {
            license,
            drafts,
            assignments,
            ..
        } = self.edit;
        let intent = WriteIntent::Amend(Box::new(move |entity| {
            assignments.unwrap_or_else(|| Assignments::judged(entity, R::payload(drafts, entity)))
        }));
        stamped(
            self.context,
            license.write(self.context, self.window, intent),
        )
    }
}

impl<'t, R: Representation> IntoFuture for Replace<'t, R> {
    type Output = Result<(), Error>;
    type IntoFuture = Pending<'t, ()>;

    fn into_future(self) -> Self::IntoFuture {
        let Replacement { license, row, .. } = self.replacement;
        let selection = self.context.attempt().adopted_selection().selection();
        let intent = WriteIntent::Replace(Box::new(move |entity| row(selection, entity)));
        stamped(
            self.context,
            license.write(self.context, self.window, intent),
        )
    }
}

impl<'t, R: Representation> IntoFuture for Delete<'t, R> {
    type Output = Result<(), Error>;
    type IntoFuture = Pending<'t, ()>;

    fn into_future(self) -> Self::IntoFuture {
        let write = self
            .license
            .write(self.context, (None, None), WriteIntent::Delete);
        stamped(self.context, write)
    }
}

impl<'t, R: Representation> IntoFuture for Terminate<'t, R> {
    type Output = Result<(), Error>;
    type IntoFuture = Pending<'t, ()>;

    fn into_future(self) -> Self::IntoFuture {
        let write = self
            .license
            .write(self.context, self.window, WriteIntent::Terminate);
        stamped(self.context, write)
    }
}

/// The request `write` runs on `context`'s attempt, refused inside a
/// lifecycle callback of the same Database before `write` is polled, and its
/// failure reporting the attempt's edition.
fn stamped<'t, T>(
    context: &'t TransactionContext,
    write: impl Future<Output = Result<T, Error>> + Send + 't,
) -> Pending<'t, T> {
    Box::pin(async move {
        context.refuse_reentry()?;
        write.await.map_err(|failure| context.stamped(failure))
    })
}
