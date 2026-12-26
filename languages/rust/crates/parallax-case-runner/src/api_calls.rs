//! The API calls a case's steps are performed through, in the Typed or the
//! Wire form. A walker asks for the call of the step it has reached and awaits
//! it, so a table of calls decides what a step asks for and never whether it
//! runs or when.

use std::fmt;
use std::pin::Pin;

use parallax::{Entity, Node, Query, Representation, TemporalPin, TypedQuery, Wire, WireQuery};
use parallax_yaml_json::{JsonValue, to_value};

use crate::case::Case;
use crate::corpus::Unassembled;
use crate::grade::canonical;
use crate::perform::read::{Delivered, Delivery, Reader, Root};
use crate::perform::{Failure, object_query};
use crate::set_up::PreparedModel;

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

/// The calls that perform the steps of a case in one form. A step whose call
/// the table lacks, or holds twice, is refused when it is reached.
pub struct ApiCalls {
    form: Form,
    reads: Vec<Box<dyn ReadCall>>,
}

impl ApiCalls {
    /// The Wire calls of every case, each built from the document its step
    /// states.
    #[must_use]
    pub fn wire() -> Self {
        Self {
            form: Form::Wire,
            reads: vec![Box::new(QueryCall {
                author: object_query,
                pin: Node::<Wire>::temporal_pin,
            })],
        }
    }

    /// A table of Typed calls holding none yet, for a case
    /// [`mirrored_by`](Case::mirrored_by) the model its structs compose.
    #[must_use]
    pub fn typed() -> TypedCalls {
        TypedCalls { reads: Vec::new() }
    }

    pub(crate) fn form(&self) -> Form {
        self.form
    }

    /// The call of a step that reads.
    pub(crate) fn read_call(&self) -> Result<&dyn ReadCall, Unassembled> {
        match &self.reads[..] {
            [call] => Ok(call.as_ref()),
            calls => Err(format!(
                "the {} calls hold {} reads for a step that reads once",
                self.form,
                calls.len()
            )),
        }
    }
}

/// A table of Typed calls, apart from [`ApiCalls`] so that what states a Typed
/// run cannot be given the Wire ones.
pub struct TypedCalls {
    reads: Vec<Box<dyn ReadCall>>,
}

impl TypedCalls {
    /// The table with a read of what `query` authors.
    #[must_use]
    pub fn read<T: Entity>(mut self, query: impl Fn() -> TypedQuery<T> + 'static) -> Self {
        self.reads.push(Box::new(QueryCall {
            author: move |_: &JsonValue| Ok(query()),
            pin: |_: &Node<T>| None,
        }));
        self
    }
}

impl From<TypedCalls> for ApiCalls {
    fn from(calls: TypedCalls) -> Self {
        Self {
            form: Form::Typed,
            reads: calls.reads,
        }
    }
}

impl Case {
    /// Holds the query `calls` read with to the Object Query the case states,
    /// canonically and with no database: two queries that select the same rows
    /// may still differ.
    ///
    /// # Errors
    ///
    /// They differ, the case is no read, or the model does not admit the
    /// query.
    pub fn check_query(&self, calls: &ApiCalls) -> Result<(), Failure> {
        let stated = self
            .when()
            .get("objectQuery")
            .ok_or_else(|| format!("{} states no objectQuery to read", self.reference))?;
        let model = PreparedModel::of(self)?;
        let query = calls.read_call()?.canonical(stated, &model)?;
        let authored = to_value(&query).map_err(|error| error.to_string())?;
        if canonical(&authored) == canonical(stated) {
            Ok(())
        } else {
            Err(Failure::Case(format!(
                "the {} query is {authored:?}, and the case states {stated:?}",
                calls.form
            )))
        }
    }
}

/// A read whose representation is erased, so one walker performs it in either
/// form.
pub(crate) trait ReadCall {
    /// The canonical document, under `model`, of the query the call reads with
    /// at a step stating the Object Query `stated`.
    fn canonical(&self, stated: &JsonValue, model: &PreparedModel) -> Result<WireQuery, Failure>;

    /// What `reader` delivers at a step stating the Object Query `stated`.
    fn deliver<'c>(
        &'c self,
        stated: &'c JsonValue,
        reader: Reader<'c>,
        delivery: Delivery,
    ) -> Pin<Box<dyn Future<Output = Result<Delivered<Root>, Failure>> + 'c>>;
}

/// The read of the query `author` answers for the Object Query a step states.
struct QueryCall<A, R: Representation> {
    author: A,
    /// Where a root stands, for a representation that tells it of any node.
    pin: fn(&Node<R>) -> Option<TemporalPin>,
}

impl<A, Q> ReadCall for QueryCall<A, Q::Target>
where
    A: Fn(&JsonValue) -> Result<Q, Unassembled>,
    Q: Query,
{
    fn canonical(&self, stated: &JsonValue, model: &PreparedModel) -> Result<WireQuery, Failure> {
        Ok(model.wire_query((self.author)(stated)?)?)
    }

    fn deliver<'c>(
        &'c self,
        stated: &'c JsonValue,
        reader: Reader<'c>,
        delivery: Delivery,
    ) -> Pin<Box<dyn Future<Output = Result<Delivered<Root>, Failure>> + 'c>> {
        Box::pin(async move {
            let query = (self.author)(stated)?;
            let delivered = match reader {
                Reader::Scope(scope) => delivery.read(scope, query).await?,
                Reader::Writable(transaction) => delivery.read(transaction, query).await?,
                Reader::ReadOnly(transaction) => delivery.read(transaction, query).await?,
            };
            Ok(delivered.observed(self.pin)?)
        })
    }
}
