//! Provenance: which root and which read or insertion published a value, and
//! so which writes it may back, and the edition of the model it was served
//! under.

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// The one process-wide counter, so every value drawn from it is distinct
/// and one drawn later is greater.
static PROCESS_COUNTER: AtomicU64 = AtomicU64::new(1);

fn next_counter_value() -> u64 {
    PROCESS_COUNTER.fetch_add(1, Ordering::Relaxed)
}

/// The edition of a Model Selection: the name its publisher chose, compared
/// only for equality, which every result and failure of an operation that
/// adopted the selection reports.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ModelEdition(Arc<str>);

impl ModelEdition {
    /// The edition named `name`, which is not empty.
    pub(crate) fn named(name: &str) -> Self {
        Self(name.into())
    }

    /// A new edition `static-<n>`, for a selection no publisher named.
    pub(crate) fn next_static() -> Self {
        Self(format!("static-{}", next_counter_value()).into())
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ModelEdition {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl PartialEq<str> for ModelEdition {
    fn eq(&self, other: &str) -> bool {
        *self.0 == *other
    }
}

impl PartialEq<&str> for ModelEdition {
    fn eq(&self, other: &&str) -> bool {
        *self.0 == **other
    }
}

/// One database root: a managed source, whose published values only its own
/// writes accept.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RootId(u64);

impl RootId {
    pub(crate) fn next() -> Self {
        Self(next_counter_value())
    }
}

/// One attempt of a transaction, unique within the process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AttemptId(u64);

impl AttemptId {
    pub(crate) fn next() -> Self {
        Self(next_counter_value())
    }
}

/// Which read produced a value, or which insertion answered it, and so which
/// writes it may back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ObjectOrigin {
    /// A read outside any transaction.
    Standalone,
    /// A read inside a read-only transaction.
    ReadOnlyTransaction,
    /// A read inside an attempt of a writable transaction.
    TransactionAttempt(ReadEvidence),
    /// An insertion an attempt admitted.
    Inserted(InsertionAuthority),
}

/// What a writable attempt's read attaches to the values it publishes: the
/// attempt, and when in it the read ran.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReadEvidence {
    attempt: AttemptId,
    read: u64,
}

impl ReadEvidence {
    /// The evidence of a read `attempt` runs now.
    pub(crate) fn now(attempt: AttemptId) -> Self {
        Self {
            attempt,
            read: next_counter_value(),
        }
    }

    pub(crate) fn attempt(self) -> AttemptId {
        self.attempt
    }

    /// Whether the read ran before the event that drew `event`.
    pub(crate) fn precedes(self, event: ProcessCounterValue) -> bool {
        self.read_at() < event
    }

    /// The counter value drawn when the read ran.
    pub(crate) fn read_at(self) -> ProcessCounterValue {
        ProcessCounterValue(self.read)
    }
}

/// The authority one admitted insertion grants the value it answered,
/// compared by identity alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct InsertionAuthority {
    attempt: AttemptId,
    id: u64,
}

impl InsertionAuthority {
    pub(crate) fn grant(attempt: AttemptId) -> Self {
        Self {
            attempt,
            id: next_counter_value(),
        }
    }

    pub(crate) fn attempt(self) -> AttemptId {
        self.attempt
    }
}

/// A number drawn from the process-wide counter, compared to learn which of
/// two events came first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct ProcessCounterValue(u64);

impl ProcessCounterValue {
    pub(crate) fn next() -> Self {
        Self(next_counter_value())
    }
}
