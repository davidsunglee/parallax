//! A Model Selection, and the selection an operation adopts with the
//! statements its root rendered for it.

use std::num::NonZeroUsize;
use std::sync::Arc;

use super::serving_model::Publication;
use crate::database_binding::{DatabaseBinding, ResolvedBinding, resolve};
use crate::error::{Error, ErrorKind};
use crate::model::DomainModel;
use crate::provenance::ModelEdition;
use crate::sql::StatementCache;
use crate::unit_work::WriteOrderRules;

/// One accepted model, placed by one binding and prepared, under the
/// edition its publisher named, with what the lifecycle extension serving
/// it attaches: the extension's `X`, which core never reads. A clone is
/// the same selection, and only a clone is.
pub struct ModelSelection<X>(Arc<Selected<X>>);

struct Selected<X> {
    model: DomainModel,
    binding: ResolvedBinding,
    write_order: Arc<WriteOrderRules>,
    edition: ModelEdition,
    extension: X,
}

impl<X> ModelSelection<X> {
    /// The selection of `model` placed by `binding` under the edition
    /// `edition`, with `extension` attached. It resolves the binding and
    /// completes every derivation that can fail, and reaches no database.
    ///
    /// # Errors
    ///
    /// A [`ErrorKind::Usage`] error coded `model-edition-empty` for an empty
    /// edition, and the refusal of a binding that does not place `model`.
    pub fn prepare(
        model: DomainModel,
        binding: &DatabaseBinding,
        edition: &str,
        extension: X,
    ) -> Result<Self, Error> {
        if edition.is_empty() {
            return Err(Error::new(
                ErrorKind::Usage,
                "model-edition-empty",
                "a model edition names its selection with at least one character",
            ));
        }
        Self::prepared(model, binding, ModelEdition::named(edition), extension)
    }

    /// The selection [`Self::prepare`] prepares, under a new edition
    /// `static-<n>`, for a root that serves one model no publisher names.
    ///
    /// # Errors
    ///
    /// The refusal of a binding that does not place `model`.
    pub fn prepare_static(
        model: DomainModel,
        binding: &DatabaseBinding,
        extension: X,
    ) -> Result<Self, Error> {
        Self::prepared(model, binding, ModelEdition::next_static(), extension)
    }

    fn prepared(
        model: DomainModel,
        binding: &DatabaseBinding,
        edition: ModelEdition,
        extension: X,
    ) -> Result<Self, Error> {
        let binding = resolve(binding, &model)?;
        Ok(Self(Arc::new(Selected {
            write_order: Arc::new(WriteOrderRules::of(&model)),
            model,
            binding,
            edition,
            extension,
        })))
    }

    #[must_use]
    pub fn model(&self) -> &DomainModel {
        &self.0.model
    }

    #[must_use]
    pub fn edition(&self) -> &ModelEdition {
        &self.0.edition
    }

    /// What the lifecycle extension serving the selection attached.
    #[must_use]
    pub fn extension(&self) -> &X {
        &self.0.extension
    }

    pub(crate) fn binding(&self) -> &ResolvedBinding {
        &self.0.binding
    }

    pub(crate) fn write_order(&self) -> &Arc<WriteOrderRules> {
        &self.0.write_order
    }

    /// Whether `other` is this very selection, whatever either's edition.
    pub(crate) fn is(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl<X> Clone for ModelSelection<X> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<X> std::fmt::Debug for ModelSelection<X> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ModelSelection")
            .field("edition", self.edition())
            .finish_non_exhaustive()
    }
}

/// The selection an operation adopted, and the statements its root renders
/// for that selection's publication: an operation's SQL is always its
/// selection's. The statements live as long as some operation, or the
/// root, holds the pair.
pub struct AdoptedSelection<X> {
    publication: Arc<Publication<X>>,
    statements: StatementCache,
}

impl<X> AdoptedSelection<X> {
    /// The selection `publication` holds, with an empty cache of `capacity`
    /// statements.
    pub(super) fn new(publication: Arc<Publication<X>>, capacity: NonZeroUsize) -> Self {
        Self {
            publication,
            statements: StatementCache::new(capacity),
        }
    }

    /// Whether the pair was adopted from `publication` itself.
    pub(super) fn adopted_from(&self, publication: &Arc<Publication<X>>) -> bool {
        Arc::ptr_eq(&self.publication, publication)
    }

    #[must_use]
    pub fn selection(&self) -> &ModelSelection<X> {
        self.publication.selection()
    }

    #[must_use]
    pub fn model(&self) -> &DomainModel {
        self.selection().model()
    }

    #[must_use]
    pub fn edition(&self) -> &ModelEdition {
        self.selection().edition()
    }

    /// `failure` reporting this selection's edition, unless it already
    /// reports one.
    #[must_use]
    pub fn stamped(&self, failure: Error) -> Error {
        failure.with_edition(self.edition())
    }

    pub(crate) fn binding(&self) -> &ResolvedBinding {
        self.selection().binding()
    }

    pub(crate) fn statements(&self) -> &StatementCache {
        &self.statements
    }
}

impl<X> std::fmt::Debug for AdoptedSelection<X> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AdoptedSelection")
            .field("edition", self.edition())
            .finish_non_exhaustive()
    }
}
