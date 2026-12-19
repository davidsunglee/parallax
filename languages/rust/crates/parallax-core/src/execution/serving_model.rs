//! The Serving Model: what holds a root's current selection, and the one
//! swap that replaces it.

use std::sync::{Arc, Mutex, PoisonError};

use super::selection::ModelSelection;
use crate::database_binding::breaking_changes;
use crate::error::{Error, ErrorKind, PublicationConflict};

/// What holds the Model Selection the roots composed from it serve, and
/// publishes its replacements.
pub struct ServingModel<X> {
    current: Mutex<Arc<Publication<X>>>,
}

/// One successful publication: the selection the Serving Model holds from
/// one swap to the next. A root pairs its statements with a publication,
/// not with the selection, so the root starts cold after every swap, even
/// one that publishes a selection it served before.
pub(super) struct Publication<X>(ModelSelection<X>);

impl<X> Publication<X> {
    pub(super) fn selection(&self) -> &ModelSelection<X> {
        &self.0
    }
}

impl<X> ServingModel<X> {
    #[must_use]
    pub fn new(selection: ModelSelection<X>) -> Self {
        Self {
            current: Mutex::new(Arc::new(Publication(selection))),
        }
    }

    /// The selection held now: the very one, reached with no compilation,
    /// I/O or callback. A publisher whose publication was refused as stale
    /// expects this one in its next.
    #[must_use]
    pub fn current(&self) -> ModelSelection<X> {
        self.publication().0.clone()
    }

    pub(super) fn publication(&self) -> Arc<Publication<X>> {
        Arc::clone(&self.current.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Replaces `expected` with `candidate`, or refuses and changes nothing.
    /// The candidate is compared with `expected`: it must be prepared for
    /// the same backend, and move no table or sequence `expected` also
    /// places nor change the allocation settings of an allocator both
    /// declare. Then `expected` must be the very selection held now,
    /// whatever either's edition, and the swap is atomic with that check.
    /// Operations that adopted the replaced selection keep it.
    ///
    /// # Errors
    ///
    /// In this order: a [`ErrorKind::Usage`] error coded
    /// `publication-backend-mismatch` for another backend, then
    /// `publication-breaking-change-refused` carrying each breaking change
    /// ([`Error::as_breaking_changes`]), then a [`ErrorKind::Conflict`]
    /// error coded `publication-conflict` naming the expected and the held
    /// editions ([`Error::as_publication_conflict`]).
    pub fn publish(
        &self,
        candidate: ModelSelection<X>,
        expected: &ModelSelection<X>,
    ) -> Result<(), Error> {
        let (serving, placed) = (expected.binding().dialect(), candidate.binding().dialect());
        if serving.name() != placed.name() {
            return Err(Error::new(
                ErrorKind::Usage,
                "publication-backend-mismatch",
                format!(
                    "publication refused: edition {:?} is prepared for {}, but edition {:?} \
                     serves {}",
                    candidate.edition().as_str(),
                    placed.name(),
                    expected.edition().as_str(),
                    serving.name()
                ),
            ));
        }
        let changes = breaking_changes(
            (expected.model(), expected.binding()),
            (candidate.model(), candidate.binding()),
        );
        if !changes.is_empty() {
            let named: Vec<String> = changes.iter().map(ToString::to_string).collect();
            return Err(Error::new(
                ErrorKind::Usage,
                "publication-breaking-change-refused",
                format!(
                    "publication refused: edition {:?} changes objects edition {:?} serves ({}); \
                     relocating a surviving table or sequence, or changing a surviving \
                     allocator's batch size, increment size or key range, needs a coordinated \
                     migration behind replacement roots",
                    candidate.edition().as_str(),
                    expected.edition().as_str(),
                    named.join("; ")
                ),
            )
            .with_breaking_changes(changes));
        }
        let mut current = self.current.lock().unwrap_or_else(PoisonError::into_inner);
        let held = current.selection();
        if !held.is(expected) {
            return Err(Error::new(
                ErrorKind::Conflict,
                "publication-conflict",
                format!(
                    "publication refused: expected edition {:?} to be serving, but edition {:?} \
                     is",
                    expected.edition().as_str(),
                    held.edition().as_str()
                ),
            )
            .with_publication_conflict(PublicationConflict::new(
                expected.edition().clone(),
                held.edition().clone(),
            )));
        }
        *current = Arc::new(Publication(candidate));
        Ok(())
    }
}

impl<X> std::fmt::Debug for ServingModel<X> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ServingModel")
            .field("current", &self.current())
            .finish()
    }
}
