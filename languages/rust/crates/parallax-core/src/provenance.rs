//! Provenance: which root and which read or insertion published a value, and
//! so which writes it may back.

use std::sync::atomic::{AtomicU64, Ordering};

/// One process-wide sequence, so every root, attempt, read and insertion
/// stamped from it is distinct and a later stamp is greater.
static STAMPS: AtomicU64 = AtomicU64::new(1);

fn stamp() -> u64 {
    STAMPS.fetch_add(1, Ordering::Relaxed)
}

/// One database root: a managed source, whose published values only its own
/// writes accept.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RootId(u64);

impl RootId {
    pub(crate) fn next() -> Self {
        Self(stamp())
    }
}

/// One attempt of a transaction, unique within the process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AttemptId(u64);

impl AttemptId {
    pub(crate) fn next() -> Self {
        Self(stamp())
    }
}

/// Which read produced a value, or which insertion answered it, and so which
/// writes it may back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Origin {
    /// A read outside any transaction.
    Standalone,
    /// A read inside a read-only transaction.
    ReadOnlyTxn,
    /// A read inside an attempt of a writable transaction.
    TxnAttempt(ReadEvidence),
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
            read: stamp(),
        }
    }

    pub(crate) fn attempt(self) -> AttemptId {
        self.attempt
    }

    /// Whether the read ran before `instant`, a stamp taken later.
    pub(crate) fn precedes(self, instant: Stamp) -> bool {
        self.read_at() < instant
    }

    /// When the read ran.
    pub(crate) fn read_at(self) -> Stamp {
        Stamp(self.read)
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
            id: stamp(),
        }
    }

    pub(crate) fn attempt(self) -> AttemptId {
        self.attempt
    }
}

/// A moment in the process's sequence, ordered against read evidence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Stamp(u64);

impl Stamp {
    pub(crate) fn now() -> Self {
        Self(stamp())
    }
}
