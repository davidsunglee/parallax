//! The case's Clock context: the Transaction Instant each flushing attempt
//! of a case runs at, which the case states as its `at`.

use std::sync::{Arc, Mutex, PoisonError};

use parallax::Timestamp;

/// The clock a case's roots read, answering the instant the attempt in
/// progress runs at, or the system clock's where its case states none.
#[derive(Debug, Clone, Default)]
pub(super) struct ScriptedClock(Arc<Mutex<Option<Timestamp>>>);

impl ScriptedClock {
    /// Has the next attempt run at `at`, the system clock's instant where
    /// it is absent.
    pub(super) fn set(&self, at: Option<Timestamp>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = at;
    }

    pub(super) fn now(&self) -> Timestamp {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .unwrap_or_else(Timestamp::now)
    }
}
