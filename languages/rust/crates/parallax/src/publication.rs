//! Model publication: a model prepared under the edition its publisher
//! names, and the Serving Model a publisher swaps it into while roots serve
//! it.

use std::fmt;
use std::marker::PhantomData;
use std::sync::Arc;

use parallax_core::{DatabaseBinding, EntityMetadata, Error, ModelEdition, ObjectQuery};

use crate::database::DatabaseModel;
use crate::read::Query;
#[cfg(feature = "serde")]
use crate::read::WireQuery;
use crate::typed_model::StructIndex;

/// Prepares `model`, placed through `binding`, as a selection named by
/// `edition`, which a [`ServingModel`] of the same kind of model can hold.
/// It resolves the binding and completes every derivation that can fail,
/// and reaches no database, so it promises nothing about the schema. A
/// publisher names a changed model by an edition it has not used before.
///
/// # Errors
///
/// A [`parallax_core::ErrorKind::Usage`] error coded `model-edition-empty`
/// for an empty edition, then the refusal of a binding that does not place
/// the whole model.
pub fn prepare_model<M: DatabaseModel>(
    model: M,
    binding: impl Into<DatabaseBinding>,
    edition: &str,
) -> Result<ModelSelection<M>, Error> {
    let (model, structs) = model.into_parts();
    parallax_core::ModelSelection::prepare(model, &binding.into(), edition, structs).map(|held| {
        ModelSelection {
            held,
            kind: PhantomData,
        }
    })
}

/// A Model Selection of a model of kind `M`, a [`crate::TypedModel`] or a
/// descriptor's [`parallax_core::DomainModel`]: one model placed by one
/// binding, prepared, and named by its edition. A clone is the same
/// selection, and only a clone is: two selections prepared alike under one
/// edition are still two.
pub struct ModelSelection<M> {
    held: parallax_core::ModelSelection<StructIndex>,
    kind: PhantomData<fn() -> M>,
}

impl<M> ModelSelection<M> {
    #[must_use]
    pub fn edition(&self) -> &ModelEdition {
        self.held.edition()
    }

    /// The canonical document of `query` under the selection's model, which
    /// reads what `query` reads: every name spelled canonically, every
    /// literal in its field's Wire form, the `includes` as the set they
    /// denote and each Temporal Selection named, a pin's and a default
    /// included. The predicate and the Sort Keys stay as they were written.
    ///
    /// # Errors
    ///
    /// The error a read of `query` under the selection reports where its
    /// model does not admit it. A document stands for a query Parallax does
    /// not execute yet, which only its read refuses.
    #[cfg(feature = "serde")]
    pub fn wire_query<Q: Query>(&self, query: Q) -> Result<WireQuery, Error> {
        let (entity, query) = authored_query(self, query)?;
        Ok(WireQuery::document(
            entity.identity().to_string(),
            query.canonical(entity)?,
        ))
    }
}

/// The entity `query` is over under the model of `selection`, and `query` as its
/// author stated it, with the defaults a read takes and nothing judged.
///
/// # Errors
///
/// The model holds no such entity, or the query holds an operand Parallax
/// cannot store.
pub fn authored_query<M, Q: Query>(
    selection: &ModelSelection<M>,
    query: Q,
) -> Result<(EntityMetadata<'_>, ObjectQuery), Error> {
    query.into_object_query(&selection.held)
}

impl<M> Clone for ModelSelection<M> {
    fn clone(&self) -> Self {
        Self {
            held: self.held.clone(),
            kind: PhantomData,
        }
    }
}

impl<M> fmt::Debug for ModelSelection<M> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.held, formatter)
    }
}

/// What holds the selection the roots composed from it serve, and
/// publishes its replacements: a selection of the same kind of model, so a
/// Typed service never switches to a model that serves no Typed read.
/// Holding a [`crate::Database`] gives no power to publish. A clone is a
/// handle to the same Serving Model.
pub struct ServingModel<M> {
    held: Arc<parallax_core::ServingModel<StructIndex>>,
    kind: PhantomData<fn() -> M>,
}

impl<M> ServingModel<M> {
    #[must_use]
    pub fn new(selection: ModelSelection<M>) -> Self {
        Self {
            held: Arc::new(parallax_core::ServingModel::new(selection.held)),
            kind: PhantomData,
        }
    }

    /// The selection held now: the very one a publisher expects to replace,
    /// and the one to expect again after a publication refused as stale.
    #[must_use]
    pub fn current(&self) -> ModelSelection<M> {
        ModelSelection {
            held: self.held.current(),
            kind: PhantomData,
        }
    }

    /// Replaces `expected` with `candidate`, or refuses and changes nothing.
    /// Each root's next read, stream and transaction attempt adopts
    /// `candidate`. One already running keeps the selection it adopted, and
    /// a root's key reservations stay with the root.
    ///
    /// # Errors
    ///
    /// In this order: a [`parallax_core::ErrorKind::Usage`] error coded
    /// `publication-backend-mismatch` for a candidate prepared for another
    /// backend than `expected`, then
    /// `publication-breaking-change-refused` for one that relocates a table
    /// or sequence `expected` also places or changes the allocation
    /// settings of an allocator both declare, carrying each change
    /// ([`Error::as_breaking_changes`]), then a
    /// [`parallax_core::ErrorKind::Conflict`] error coded
    /// `publication-conflict` when `expected` is not the very selection held
    /// now, whatever its edition, naming the expected and the held editions
    /// ([`Error::as_publication_conflict`]).
    pub fn publish(
        &self,
        candidate: ModelSelection<M>,
        expected: &ModelSelection<M>,
    ) -> Result<(), Error> {
        self.held.publish(candidate.held, &expected.held)
    }

    pub(crate) fn held(&self) -> Arc<parallax_core::ServingModel<StructIndex>> {
        Arc::clone(&self.held)
    }
}

impl<M> Clone for ServingModel<M> {
    fn clone(&self) -> Self {
        Self {
            held: Arc::clone(&self.held),
            kind: PhantomData,
        }
    }
}

impl<M> fmt::Debug for ServingModel<M> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.held, formatter)
    }
}
