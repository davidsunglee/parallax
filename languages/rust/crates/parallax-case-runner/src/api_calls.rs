//! The API calls a case's steps are performed through, in the Typed or the
//! Wire form. A walker asks for the call of the step it has reached and awaits
//! it, so a table of calls decides what a step asks for and never whether it
//! runs or when.

pub(crate) mod authored;
mod differences;
mod entity;
pub(crate) mod objects;
mod profile;
mod row;
mod wire;

use std::collections::BTreeMap;
use std::fmt;
use std::rc::Rc;

use parallax::__private::KeyFieldType;
use parallax::{
    ConcreteEntity, Entity, Node, Query, Representation, TemporalPin, TypedModel, TypedQuery, Wire,
};
use parallax_yaml_json::JsonValue;
use serde::de::DeserializeOwned;

use crate::case::Case;
use crate::corpus::Unassembled;
use crate::grade::canonical;
use crate::perform::read::{Delivered, Delivery, Reader};
use crate::perform::write_sequence::Mutation;
use crate::perform::{Failure, allocated, object_query, stated_reads, write_sequence};
use crate::set_up::PreparedModel;
use authored::{Asked, Speller};
pub use differences::RecordedDifference;
pub use entity::EntityCalls;
use objects::{Object, Pending, WriterOf, Writers, published};
use profile::Profile;
pub use row::Row;

/// The form a developer works in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Form {
    Typed,
    Wire,
}

impl fmt::Display for Form {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Typed => "typed",
            Self::Wire => "wire",
        })
    }
}

/// The read of one step, or of each step that names none of its own.
struct StepRead {
    step: Option<usize>,
    call: Rc<dyn ReadCall>,
}

/// The calls that perform the steps of a case in one form. A case is refused
/// where a step's call is missing or held twice.
pub struct ApiCalls {
    reads: Vec<StepRead>,
    writers: Rc<Writers>,
}

impl ApiCalls {
    /// The Wire calls of every case, each built from the document its step
    /// states.
    #[must_use]
    pub fn wire() -> Self {
        Self {
            reads: vec![StepRead {
                step: None,
                call: Rc::new(QueryCall {
                    form: Form::Wire,
                    author: object_query,
                    pin: Node::<Wire>::temporal_pin,
                }),
            }],
            writers: Rc::new(Writers::new(
                Form::Wire,
                vec![Box::new(WriterOf::<Wire>(Box::new(wire::WireWriter)))],
            )),
        }
    }

    /// A table of Typed calls holding none yet, for a case
    /// [`mirrored_by`](Case::mirrored_by) the model its structs compose.
    #[must_use]
    pub fn typed() -> TypedCalls {
        TypedCalls {
            reads: Vec::new(),
            writers: Vec::new(),
        }
    }

    pub(crate) fn form(&self) -> Form {
        self.writers.form()
    }

    pub(crate) fn writers(&self) -> &Rc<Writers> {
        &self.writers
    }

    /// The read each of `steps` makes: the one naming the step, else the one
    /// naming none. A Typed read no step makes is refused, since it was
    /// written for a step the case lacks.
    pub(crate) fn reads(
        &self,
        steps: impl IntoIterator<Item = usize>,
    ) -> Result<BTreeMap<usize, Rc<dyn ReadCall>>, Unassembled> {
        let mut made = vec![false; self.reads.len()];
        let held = |step: Option<usize>| -> Vec<usize> {
            let reads = self.reads.iter().enumerate();
            reads
                .filter(|(_, read)| read.step == step)
                .map(|(index, _)| index)
                .collect()
        };
        let mut calls = BTreeMap::new();
        for step in steps {
            let named = held(Some(step));
            let reads = if named.is_empty() { held(None) } else { named };
            let [read] = reads[..] else {
                return Err(format!(
                    "the {} calls hold {} reads for a step that reads once",
                    self.form(),
                    reads.len()
                ));
            };
            made[read] = true;
            calls.insert(step, Rc::clone(&self.reads[read].call));
        }
        if self.form() == Form::Typed && made.contains(&false) {
            return Err("the typed calls hold a read no step makes".to_owned());
        }
        Ok(calls)
    }
}

/// A table of Typed calls, apart from [`ApiCalls`] so that what states a Typed
/// run cannot be given the Wire ones.
pub struct TypedCalls {
    reads: Vec<StepRead>,
    writers: Vec<Box<dyn objects::AnyWriter>>,
}

impl TypedCalls {
    /// The table with a read of what `query` authors, which every step that
    /// reads makes unless it has [one of its own](Self::read_step).
    #[must_use]
    pub fn read<T: Entity<FrameworkOwned: Profile>>(
        self,
        query: impl Fn() -> TypedQuery<T> + 'static,
    ) -> Self {
        self.reading(None, query)
    }

    /// The table with the read of what `query` authors that the step at the
    /// index `step` makes.
    #[must_use]
    pub fn read_step<T: Entity<FrameworkOwned: Profile>>(
        self,
        step: usize,
        query: impl Fn() -> TypedQuery<T> + 'static,
    ) -> Self {
        self.reading(Some(step), query)
    }

    fn reading<T: Entity<FrameworkOwned: Profile>>(
        mut self,
        step: Option<usize>,
        query: impl Fn() -> TypedQuery<T> + 'static,
    ) -> Self {
        let call = Rc::new(QueryCall {
            form: Form::Typed,
            author: move |_: &JsonValue| Ok(query()),
            pin: T::FrameworkOwned::pin::<T>,
        });
        self.reads.push(StepRead { step, call });
        self
    }

    /// The table with the writes, edits and relationships of the objects of
    /// `T`.
    #[must_use]
    pub fn objects<T>(mut self, calls: EntityCalls<T>) -> Self
    where
        T: ConcreteEntity<FrameworkOwned: Profile, Key: KeyFieldType + DeserializeOwned>,
    {
        self.writers.push(Box::new(WriterOf::<T>(Box::new(calls))));
        self
    }
}

impl From<TypedCalls> for ApiCalls {
    fn from(calls: TypedCalls) -> Self {
        Self {
            reads: calls.reads,
            writers: Rc::new(Writers::new(Form::Typed, calls.writers)),
        }
    }
}

impl Case {
    /// Holds each query `calls` reads with to what the case states of it,
    /// canonically and with no database, since two queries that select the
    /// same rows may still differ: a step's to its Object Query, and a
    /// write's read of the rows it addresses to those rows' keys. A Typed query
    /// is spelled here as its author stated it, so that one the case rejects is
    /// held too, and every one the model admits is spelled as
    /// [`wire_query`](parallax::ModelSelection::wire_query) writes it. No call
    /// answers the object of a rejected insertion, so what builds it is held to
    /// the row here. A form with no call to allocate a key ahead of its insertion
    /// is refused a case that does.
    ///
    /// # Errors
    ///
    /// A query or an insertion differs, a step's call is missing or held twice,
    /// the runner cannot spell what one states, or the model does not admit a
    /// query the case does not reject.
    pub fn check_calls(&self, calls: &ApiCalls) -> Result<(), Failure> {
        self.check_calls_spelled_by(calls, authored::document)
    }

    fn check_calls_spelled_by(&self, calls: &ApiCalls, speller: Speller) -> Result<(), Failure> {
        let (prepared, model, form) = (PreparedModel::of(self)?, self.model()?, calls.form());
        let rejected = self.shape == "rejected";
        let agree = |asked: Asked, stated: &JsonValue, refusable: bool| {
            let made = asked.document(model, speller, refusable)?;
            if made == canonical(stated) {
                Ok(())
            } else {
                Err(Failure::Case(format!(
                    "the {form} query is {made:?}, and the case states {stated:?}"
                )))
            }
        };
        let stated = stated_reads(self)?;
        let mut reads = calls.reads(stated.keys().copied())?;
        for (step, stated) in &stated {
            if let Some(call) = reads.remove(step) {
                agree(call.asked(stated, &prepared)?, stated, rejected)?;
            }
        }
        if let Some(entity) = allocated(self, model)? {
            let entity = entity.identity().to_string();
            calls.writers.of(&entity)?.allocation()?;
        }
        let units = write_sequence::units(self)?;
        for keyed in write_sequence::keyed_reads(self, &units)? {
            let writer = calls.writers.of(&keyed.entity)?;
            agree(writer.asked(&keyed, &prepared)?, &keyed.stated(), false)?;
        }
        if rejected {
            let served = self.mirror().map_or(model, TypedModel::domain_model);
            let writes = units.values().flatten();
            for write in writes.filter(|write| write.mutation == Mutation::Insert) {
                calls.writers.hold_insertion(served, write)?;
            }
        }
        Ok(())
    }
}

/// A read whose representation is erased, so one walker performs it in either
/// form.
pub(crate) trait ReadCall {
    /// The query the call reads with, under `model`, at a step stating the
    /// Object Query `stated`.
    fn asked(&self, stated: &JsonValue, model: &PreparedModel) -> Result<Asked, Failure>;

    /// What `reader` delivers at a step stating the Object Query `stated`, each
    /// object holding `writers`.
    fn deliver<'c>(
        &'c self,
        stated: &'c JsonValue,
        reader: Reader<'c>,
        delivery: Delivery,
        writers: &'c Rc<Writers>,
    ) -> Pending<'c, Delivered<Rc<dyn Object>>>;
}

/// The read of the query `author` answers for the Object Query a step states.
struct QueryCall<A, R: Representation> {
    form: Form,
    author: A,
    /// Where a node stands, for one of a temporal entity.
    pin: fn(&Node<R>) -> Option<TemporalPin>,
}

impl<A, Q> ReadCall for QueryCall<A, Q::Target>
where
    A: Fn(&JsonValue) -> Result<Q, Unassembled>,
    Q: Query,
{
    fn asked(&self, stated: &JsonValue, model: &PreparedModel) -> Result<Asked, Failure> {
        model.asked(self.form, || (self.author)(stated))
    }

    fn deliver<'c>(
        &'c self,
        stated: &'c JsonValue,
        reader: Reader<'c>,
        delivery: Delivery,
        writers: &'c Rc<Writers>,
    ) -> Pending<'c, Delivered<Rc<dyn Object>>> {
        Box::pin(async move {
            let query = (self.author)(stated)?;
            let delivered = match reader {
                Reader::Scope(scope) => delivery.read(scope, query).await?,
                Reader::Writable(transaction) => delivery.read(transaction, query).await?,
                Reader::ReadOnly(transaction) => delivery.read(transaction, query).await?,
            };
            Ok(delivered.map(|node| {
                let pin = (self.pin)(&node);
                published(node, pin, writers)
            }))
        })
    }
}

#[cfg(test)]
mod tests;
