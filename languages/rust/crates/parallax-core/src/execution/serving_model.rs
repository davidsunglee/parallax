//! The Serving Model: what holds a root's current selection.

use std::sync::{Mutex, PoisonError};

use super::selection::ModelSelection;

/// What holds the Model Selection the roots composed from it serve.
pub struct ServingModel<X> {
    current: Mutex<ModelSelection<X>>,
}

impl<X> ServingModel<X> {
    #[must_use]
    pub fn new(selection: ModelSelection<X>) -> Self {
        Self {
            current: Mutex::new(selection),
        }
    }

    /// The selection held now: the very one, reached with no compilation,
    /// I/O or callback.
    #[must_use]
    pub fn current(&self) -> ModelSelection<X> {
        self.current
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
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
