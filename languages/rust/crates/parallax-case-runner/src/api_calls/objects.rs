//! The objects a run holds from one step to the next, with their
//! representation erased, so one walker writes, edits and navigates them in
//! either form.

use std::any::Any;
use std::collections::BTreeMap;
use std::fmt;
use std::pin::Pin;
use std::ptr;
use std::rc::Rc;

use parallax::__private::{NontemporalRepresentation, TemporalRepresentation};
use parallax::{
    AttributeMetadata, Delete, DomainModel, Edit, Edited, EntityMetadata, Inserted, Multiplicity,
    Node, Representation, TemporalDimension, TemporalPin, Terminate, Timestamp, TransactionContext,
    Value, WireObject,
};
use parallax_yaml_json::JsonValue;

use super::Form;
use super::authored::Asked;
use super::row::Row;
use crate::corpus::{self, Unassembled};
use crate::grade::{canonical, present};
use crate::json::{member, object, string};
use crate::perform::Failure;
use crate::perform::read::Root;
use crate::perform::write_sequence::Write;
use crate::set_up::PreparedModel;
use crate::wire;

pub(crate) type Pending<'a, T> = Pin<Box<dyn Future<Output = Result<T, Failure>> + 'a>>;

/// The members of an object a call builds, by name and judged by nothing.
pub(crate) type Members<'m> = BTreeMap<&'m str, Value>;

/// What a relationship an object's read loaded reaches.
pub enum Related {
    One(Option<Rc<dyn Object>>),
    Many(Vec<Rc<dyn Object>>),
}

/// An object a read published or an insertion answered.
pub trait Object {
    fn to_wire(&self) -> WireObject;

    /// Where the object's read stood, for a temporal object a read published.
    fn pin(&self) -> Option<TemporalPin>;

    /// Where the object's row is held, which tells it from an equal one.
    fn row(&self) -> *const ();

    /// What the object's struct or Wire row, one of `entity`, holds for each
    /// member it declares, a member with no value as null.
    fn members(&self, entity: EntityMetadata<'_>) -> Result<JsonValue, Unassembled>;

    /// What the relationship `relationship` reaches, `None` where the object's
    /// read did not load it.
    fn related(&self, relationship: &str) -> Result<Option<Related>, Unassembled>;

    /// An edit assigning `assigned`.
    fn edit(&self, assigned: &Row) -> Result<Rc<dyn EditedObject>, Unassembled>;

    fn delete<'a>(&self, tx: &'a TransactionContext) -> Result<Pending<'a, ()>, Unassembled>;

    fn terminate<'a>(
        &self,
        tx: &'a TransactionContext,
        until: Option<Timestamp>,
    ) -> Result<Pending<'a, ()>, Unassembled>;
}

/// The value an edit of an [`Object`] derives.
pub trait EditedObject {
    fn to_wire(&self) -> Result<WireObject, parallax::Error>;

    /// Where the value's row is held.
    fn row(&self) -> Result<*const (), parallax::Error>;

    /// The value's members, as [`Object::members`] reads them.
    fn members(&self, entity: EntityMetadata<'_>) -> Result<JsonValue, Failure>;

    /// The object edited.
    fn source(&self) -> Rc<dyn Object>;

    /// A further edit assigning `assigned`.
    fn edit(&self, assigned: &Row) -> Result<Rc<dyn EditedObject>, Unassembled>;

    fn amend(
        self: Rc<Self>,
        tx: &TransactionContext,
        until: Option<Timestamp>,
    ) -> Result<Pending<'_, ()>, Unassembled>;

    fn replace(
        self: Rc<Self>,
        tx: &TransactionContext,
        until: Option<Timestamp>,
    ) -> Result<Pending<'_, ()>, Unassembled>;
}

/// The Temporal Selection of the latest milestone.
fn latest() -> JsonValue {
    object([("asOf", string("latest"))])
}

/// The member of an Object Query's `temporal` that selects the latest
/// Transaction Time.
fn latest_transaction_time() -> (&'static str, JsonValue) {
    ("transaction-time", latest())
}

/// The Transaction Time an Object Query over `entity` takes where it states none
/// (`m-object-query`), as a member of its `temporal`. None where the entity has
/// no such dimension.
pub(crate) fn default_transaction_time(
    entity: EntityMetadata<'_>,
) -> Option<(&'static str, JsonValue)> {
    let axis = entity.as_of_axis(TemporalDimension::TransactionTime);
    axis.map(|_| latest_transaction_time())
}

/// The current rows of one entity that a unit's writes address by key.
#[derive(Debug)]
pub(crate) struct Keyed {
    pub(crate) entity: String,
    /// The name of the entity's key attribute.
    pub(crate) key: String,
    /// The entity declaring the key: the root of a family, for its subtypes.
    pub(crate) declaring: String,
    pub(crate) keys: Vec<Value>,
    /// Each dimension the entity's rows are versioned on.
    pub(crate) dimensions: Vec<TemporalDimension>,
    /// The Valid-Time instant the rows are read at, where a write states one.
    pub(crate) valid_at: Option<Timestamp>,
}

impl Keyed {
    /// The canonical Object Query of the rows, which the query of each form is
    /// held to.
    pub(crate) fn stated(&self) -> JsonValue {
        let values = self.keys.iter().map(wire::literal).collect();
        let keyed = object([
            ("path", string(format!("{}.{}", self.declaring, self.key))),
            ("values", JsonValue::Sequence(values)),
        ]);
        let pins = self.dimensions.iter().map(|dimension| match dimension {
            TemporalDimension::ValidTime => {
                let at = self.valid_at.map(Value::Timestamp);
                let pin = at.map(|at| object([("asOf", wire::literal(&at))]));
                ("valid-time", pin.unwrap_or_else(latest))
            }
            TemporalDimension::TransactionTime => latest_transaction_time(),
        });
        let temporal = (!self.dimensions.is_empty()).then(|| ("temporal", object(pins)));
        let query = [
            ("target", string(&self.entity)),
            ("predicate", object([("in", keyed)])),
        ];
        object(query.into_iter().chain(temporal))
    }
}

/// A call that allocates a key of the entity it is given, one its writer
/// states the objects of, and answers the key's literal.
pub(crate) type Allocate =
    for<'t> fn(&'t TransactionContext, EntityMetadata<'t>) -> Pending<'t, JsonValue>;

/// The calls of one representation: the values its form states, handed to the
/// verb the walker asks for.
pub(crate) trait Writer<R: Representation> {
    /// Whether the writer states objects of `entity`.
    fn writes(&self, entity: &str) -> bool;

    /// The draft assigning `assigned`.
    fn draft(&self, assigned: &Row) -> Result<R::Draft, Unassembled>;

    /// What `row`, one of `entity`, holds for each member it declares.
    fn members(&self, entity: EntityMetadata<'_>, row: &R::Row) -> Result<JsonValue, Unassembled>;

    /// What the relationship `relationship` of `node` reaches.
    fn related(
        &self,
        node: &Node<R>,
        relationship: &str,
        writers: &Rc<Writers>,
    ) -> Result<Option<Related>, Unassembled>;

    /// The query [`current`](Self::current) reads.
    fn asked(&self, keyed: &Keyed, model: &PreparedModel) -> Result<Asked, Failure>;

    fn current<'a>(
        &'a self,
        tx: &'a TransactionContext,
        keyed: &'a Keyed,
        writers: &'a Rc<Writers>,
    ) -> Pending<'a, Vec<Rc<dyn Object>>>;

    /// The members of the object of `entity` an insertion of `row` builds. None
    /// where the call hands over the row itself.
    fn built<'m>(
        &self,
        _: EntityMetadata<'m>,
        _: &Row,
    ) -> Result<Option<Members<'m>>, Unassembled> {
        Ok(None)
    }

    fn allocation(&self) -> Result<Allocate, Unassembled>;

    fn insert<'a>(
        &self,
        tx: &'a TransactionContext,
        write: &Write,
    ) -> Result<Pending<'a, Inserted<R>>, Unassembled>;

    /// The verb `write` names, of the target its key and revision state.
    fn target<'a>(
        &self,
        tx: &'a TransactionContext,
        write: &Write,
    ) -> Result<Pending<'a, ()>, Unassembled>;

    fn amend<'a>(
        &self,
        tx: &'a TransactionContext,
        edit: Edit<R>,
        until: Option<Timestamp>,
    ) -> Result<Pending<'a, ()>, Unassembled>;

    fn replace<'a>(
        &self,
        tx: &'a TransactionContext,
        edit: Edit<R>,
        until: Option<Timestamp>,
    ) -> Result<Pending<'a, ()>, Unassembled>;

    fn delete<'a>(
        &self,
        tx: &'a TransactionContext,
        handle: &ObjectHandle<R>,
    ) -> Result<Pending<'a, ()>, Unassembled>;

    fn terminate<'a>(
        &self,
        tx: &'a TransactionContext,
        handle: &ObjectHandle<R>,
        until: Option<Timestamp>,
    ) -> Result<Pending<'a, ()>, Unassembled>;
}

/// The writers of a run, held by the objects it publishes.
pub struct Writers {
    form: Form,
    writers: Vec<Box<dyn AnyWriter>>,
}

impl Writers {
    pub(crate) fn new(form: Form, writers: Vec<Box<dyn AnyWriter>>) -> Self {
        Self { form, writers }
    }

    pub(crate) fn form(&self) -> Form {
        self.form
    }

    /// Holds `observed`, one of `entity` that a call derived from the values
    /// `stated`, to each of them and, where it is an edit of `source`, to every
    /// other field `source` holds: a call that left one out, stated another or
    /// changed one besides would derive a value its step does not.
    pub(crate) fn hold(
        &self,
        entity: EntityMetadata<'_>,
        stated: &Row,
        source: Option<&Root>,
        observed: &Root,
    ) -> Result<(), Unassembled> {
        let entity = observed.concrete(entity)?;
        for (name, literal) in stated.stated().iter() {
            let held = member(&observed.wire, name).unwrap_or(&JsonValue::Null);
            let same = match entity.attribute(name) {
                Some(attribute) => elements(attribute, literal)
                    .is_some_and(|stated| Some(stated) == elements(attribute, held)),
                None => canonical(&present(literal)) == canonical(&present(held)),
            };
            if !same {
                return Err(self.misstated(entity, name, held, literal));
            }
        }
        let Some(source) = source else {
            return Ok(());
        };
        let carried = entity.fields().map(|field| field.name());
        for name in carried.filter(|name| !stated.states(name)) {
            let [held, carried] =
                [observed, source].map(|root| member(&root.wire, name).unwrap_or(&JsonValue::Null));
            if held != carried {
                return Err(format!(
                    "the {} calls edit {name} of {} from {carried:?} to {held:?}, and the step \
                     states no {name}",
                    self.form,
                    entity.identity()
                ));
            }
        }
        Ok(())
    }

    /// Holds the object of `model` that the insertion `write` builds to its row:
    /// each member the row states, and no other but a null one.
    pub(super) fn hold_insertion(
        &self,
        model: &DomainModel,
        write: &Write,
    ) -> Result<(), Unassembled> {
        let entity = corpus::entity(model, &write.entity)?;
        let Some(built) = self.of(&write.entity)?.built(entity, &write.row)? else {
            return Ok(());
        };
        let unstated =
            |(name, value): &(&&str, &Value)| !write.row.states(name) && **value != Value::Null;
        if let Some((name, value)) = built.iter().find(unstated) {
            return Err(format!(
                "the {} calls insert {name} of {} as {value:?}, and the row states no {name}",
                self.form,
                entity.identity()
            ));
        }
        for (name, literal) in write.row.stated().iter() {
            let stated = entity
                .attribute(name)
                .and_then(|attribute| wire::value(attribute.neutral_type(), literal));
            let held = built.get(name).unwrap_or(&Value::Null);
            if stated.as_ref() != Some(held) {
                return Err(self.misstated(entity, name, held, literal));
            }
        }
        Ok(())
    }

    /// Why a call that states `name` of `entity` as `held` is refused, where its
    /// step states `literal`.
    fn misstated(
        &self,
        entity: EntityMetadata<'_>,
        name: &str,
        held: &dyn fmt::Debug,
        literal: &JsonValue,
    ) -> Unassembled {
        format!(
            "the {} calls state {name} of {} as {held:?}, and the step as {literal:?}",
            self.form,
            entity.identity()
        )
    }

    /// The one writer of `entity`.
    pub(crate) fn of(&self, entity: &str) -> Result<&dyn AnyWriter, Unassembled> {
        let writers = self.writers.iter().map(AsRef::as_ref);
        self.once(entity, writers.filter(|writer| writer.writes(entity)))
    }

    /// The one writer of the objects of `R`.
    fn writer<R: Representation>(&self) -> Result<&dyn Writer<R>, Unassembled> {
        let writers = self.writers.iter().filter_map(|writer| {
            let writer: &dyn Any = writer.as_ref();
            writer.downcast_ref::<WriterOf<R>>()
        });
        self.once(std::any::type_name::<R>(), writers)
            .map(|writer| writer.0.as_ref())
    }

    /// The one of `writers`, which state `stated`.
    fn once<W>(
        &self,
        stated: &str,
        mut writers: impl Iterator<Item = W>,
    ) -> Result<W, Unassembled> {
        match (writers.next(), writers.count()) {
            (Some(writer), 0) => Ok(writer),
            (first, others) => Err(format!(
                "the {} calls state {stated} {} times rather than once",
                self.form,
                others + usize::from(first.is_some())
            )),
        }
    }
}

/// The values `literal` spells for `attribute`: the elements of a list, the one
/// value of any other, or `None` where it spells no value of either.
fn elements(attribute: AttributeMetadata<'_>, literal: &JsonValue) -> Option<Vec<Value>> {
    let value = |literal| wire::value(attribute.neutral_type(), literal);
    match (attribute.multiplicity(), literal) {
        (Multiplicity::One, literal) => value(literal).map(|value| vec![value]),
        (Multiplicity::Many, JsonValue::Sequence(elements)) => elements.iter().map(value).collect(),
        (Multiplicity::Many, _) => None,
    }
}

/// A [`Writer`] whose representation is erased.
pub(crate) trait AnyWriter: Any {
    fn writes(&self, entity: &str) -> bool;

    fn asked(&self, keyed: &Keyed, model: &PreparedModel) -> Result<Asked, Failure>;

    fn built<'m>(
        &self,
        entity: EntityMetadata<'m>,
        row: &Row,
    ) -> Result<Option<Members<'m>>, Unassembled>;

    fn current<'a>(
        &'a self,
        tx: &'a TransactionContext,
        keyed: &'a Keyed,
        writers: &'a Rc<Writers>,
    ) -> Pending<'a, Vec<Rc<dyn Object>>>;

    fn allocation(&self) -> Result<Allocate, Unassembled>;

    fn insert<'a>(
        &self,
        tx: &'a TransactionContext,
        write: &Write,
        writers: &Rc<Writers>,
    ) -> Result<Pending<'a, Rc<dyn Object>>, Unassembled>;

    fn target<'a>(
        &self,
        tx: &'a TransactionContext,
        write: &Write,
    ) -> Result<Pending<'a, ()>, Unassembled>;
}

pub(crate) struct WriterOf<R: Representation>(pub(crate) Box<dyn Writer<R>>);

impl<R: Representation> AnyWriter for WriterOf<R> {
    fn writes(&self, entity: &str) -> bool {
        self.0.writes(entity)
    }

    fn asked(&self, keyed: &Keyed, model: &PreparedModel) -> Result<Asked, Failure> {
        self.0.asked(keyed, model)
    }

    fn built<'m>(
        &self,
        entity: EntityMetadata<'m>,
        row: &Row,
    ) -> Result<Option<Members<'m>>, Unassembled> {
        self.0.built(entity, row)
    }

    fn current<'a>(
        &'a self,
        tx: &'a TransactionContext,
        keyed: &'a Keyed,
        writers: &'a Rc<Writers>,
    ) -> Pending<'a, Vec<Rc<dyn Object>>> {
        self.0.current(tx, keyed, writers)
    }

    fn allocation(&self) -> Result<Allocate, Unassembled> {
        self.0.allocation()
    }

    fn insert<'a>(
        &self,
        tx: &'a TransactionContext,
        write: &Write,
        writers: &Rc<Writers>,
    ) -> Result<Pending<'a, Rc<dyn Object>>, Unassembled> {
        let inserted = self.0.insert(tx, write)?;
        let writers = Rc::clone(writers);
        Ok(Box::pin(async move {
            let handle = ObjectHandle::Inserted(inserted.await?);
            Ok(Rc::new(TypedObject {
                handle,
                pin: None,
                writers,
            }) as Rc<dyn Object>)
        }))
    }

    fn target<'a>(
        &self,
        tx: &'a TransactionContext,
        write: &Write,
    ) -> Result<Pending<'a, ()>, Unassembled> {
        self.0.target(tx, write)
    }
}

/// The public API's handle to an object of `R`: a read's or an insertion's.
pub enum ObjectHandle<R: Representation> {
    Read(Node<R>),
    Inserted(Inserted<R>),
}

impl<R: Representation> ObjectHandle<R> {
    fn row(&self) -> &R::Row {
        match self {
            Self::Read(node) => node,
            Self::Inserted(inserted) => inserted,
        }
    }

    pub(crate) fn delete<'t>(&self, tx: &'t TransactionContext) -> Delete<'t, R>
    where
        R: NontemporalRepresentation,
    {
        match self {
            Self::Read(node) => tx.delete(node),
            Self::Inserted(inserted) => tx.delete(inserted),
        }
    }

    pub(crate) fn terminate<'t>(&self, tx: &'t TransactionContext) -> Terminate<'t, R>
    where
        R: TemporalRepresentation,
    {
        match self {
            Self::Read(node) => tx.terminate(node),
            Self::Inserted(inserted) => tx.terminate(inserted),
        }
    }
}

/// An object of `R` and the calls of the run holding it.
struct TypedObject<R: Representation> {
    handle: ObjectHandle<R>,
    pin: Option<TemporalPin>,
    writers: Rc<Writers>,
}

/// The object `node`, which a read published at `pin`.
pub(crate) fn published<R: Representation>(
    node: Node<R>,
    pin: Option<TemporalPin>,
    writers: &Rc<Writers>,
) -> Rc<dyn Object> {
    Rc::new(TypedObject {
        handle: ObjectHandle::Read(node),
        pin,
        writers: Rc::clone(writers),
    })
}

impl<R: Representation> Object for TypedObject<R> {
    fn to_wire(&self) -> WireObject {
        match &self.handle {
            ObjectHandle::Read(node) => node.to_wire(),
            ObjectHandle::Inserted(inserted) => inserted.to_wire(),
        }
    }

    fn pin(&self) -> Option<TemporalPin> {
        self.pin
    }

    fn row(&self) -> *const () {
        ptr::from_ref(self.handle.row()).cast()
    }

    fn members(&self, entity: EntityMetadata<'_>) -> Result<JsonValue, Unassembled> {
        let writer = self.writers.writer::<R>()?;
        writer.members(entity, self.handle.row())
    }

    fn related(&self, relationship: &str) -> Result<Option<Related>, Unassembled> {
        match &self.handle {
            ObjectHandle::Read(node) => {
                let writer = self.writers.writer::<R>()?;
                writer.related(node, relationship, &self.writers)
            }
            ObjectHandle::Inserted(_) => Ok(None),
        }
    }

    fn edit(&self, assigned: &Row) -> Result<Rc<dyn EditedObject>, Unassembled> {
        let assigned = self.writers.writer::<R>()?.draft(assigned)?;
        Ok(Rc::new(TypedEditedObject {
            edited: match &self.handle {
                ObjectHandle::Read(node) => {
                    EditedHandle::Read(node.edit(|draft| *draft = assigned))
                }
                ObjectHandle::Inserted(inserted) => {
                    EditedHandle::Inserted(inserted.edit(|draft| *draft = assigned))
                }
            },
            pin: self.pin,
            writers: Rc::clone(&self.writers),
        }))
    }

    fn delete<'a>(&self, tx: &'a TransactionContext) -> Result<Pending<'a, ()>, Unassembled> {
        self.writers.writer::<R>()?.delete(tx, &self.handle)
    }

    fn terminate<'a>(
        &self,
        tx: &'a TransactionContext,
        until: Option<Timestamp>,
    ) -> Result<Pending<'a, ()>, Unassembled> {
        let writer = self.writers.writer::<R>()?;
        writer.terminate(tx, &self.handle, until)
    }
}

enum EditedHandle<R: Representation> {
    Read(Edited<R>),
    Inserted(Edited<R, Inserted<R>>),
}

/// An edit of an object of `R` and the calls of the run holding it.
struct TypedEditedObject<R: Representation> {
    edited: EditedHandle<R>,
    /// Where the read of the object edited stood.
    pin: Option<TemporalPin>,
    writers: Rc<Writers>,
}

impl<R: Representation> TypedEditedObject<R> {
    fn value(&self) -> Result<&R::Row, parallax::Error> {
        match &self.edited {
            EditedHandle::Read(edited) => edited.value(),
            EditedHandle::Inserted(edited) => edited.value(),
        }
    }

    fn into_edit(self) -> (Edit<R>, Rc<Writers>) {
        let edit = match self.edited {
            EditedHandle::Read(edited) => edited.into(),
            EditedHandle::Inserted(edited) => edited.into(),
        };
        (edit, self.writers)
    }
}

impl<R: Representation> Clone for TypedEditedObject<R> {
    fn clone(&self) -> Self {
        Self {
            edited: match &self.edited {
                EditedHandle::Read(edited) => EditedHandle::Read(edited.clone()),
                EditedHandle::Inserted(edited) => EditedHandle::Inserted(edited.clone()),
            },
            pin: self.pin,
            writers: Rc::clone(&self.writers),
        }
    }
}

impl<R: Representation> EditedObject for TypedEditedObject<R> {
    fn to_wire(&self) -> Result<WireObject, parallax::Error> {
        match &self.edited {
            EditedHandle::Read(edited) => edited.to_wire(),
            EditedHandle::Inserted(edited) => edited.to_wire(),
        }
    }

    fn row(&self) -> Result<*const (), parallax::Error> {
        Ok(ptr::from_ref(self.value()?).cast())
    }

    fn members(&self, entity: EntityMetadata<'_>) -> Result<JsonValue, Failure> {
        let writer = self.writers.writer::<R>()?;
        Ok(writer.members(entity, self.value()?)?)
    }

    fn source(&self) -> Rc<dyn Object> {
        Rc::new(TypedObject {
            handle: match &self.edited {
                EditedHandle::Read(edited) => ObjectHandle::Read(edited.source().clone()),
                EditedHandle::Inserted(edited) => ObjectHandle::Inserted(edited.source().clone()),
            },
            pin: self.pin,
            writers: Rc::clone(&self.writers),
        })
    }

    fn edit(&self, assigned: &Row) -> Result<Rc<dyn EditedObject>, Unassembled> {
        let assigned = self.writers.writer::<R>()?.draft(assigned)?;
        Ok(Rc::new(Self {
            edited: match &self.edited {
                EditedHandle::Read(edited) => {
                    EditedHandle::Read(edited.edit(|draft| *draft = assigned))
                }
                EditedHandle::Inserted(edited) => {
                    EditedHandle::Inserted(edited.edit(|draft| *draft = assigned))
                }
            },
            pin: self.pin,
            writers: Rc::clone(&self.writers),
        }))
    }

    fn amend(
        self: Rc<Self>,
        tx: &TransactionContext,
        until: Option<Timestamp>,
    ) -> Result<Pending<'_, ()>, Unassembled> {
        let (edit, writers) = Rc::unwrap_or_clone(self).into_edit();
        writers.writer::<R>()?.amend(tx, edit, until)
    }

    fn replace(
        self: Rc<Self>,
        tx: &TransactionContext,
        until: Option<Timestamp>,
    ) -> Result<Pending<'_, ()>, Unassembled> {
        let (edit, writers) = Rc::unwrap_or_clone(self).into_edit();
        writers.writer::<R>()?.replace(tx, edit, until)
    }
}
