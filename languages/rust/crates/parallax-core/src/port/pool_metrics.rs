//! What a runtime publishes about the pools it keeps.

use std::error::Error;

use super::{Route, RouteReadiness};

/// What the connections of a pool serve.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PoolPurpose {
    /// The work a [`ReadPolicy`](super::ReadPolicy) routes, and every write.
    Application,
    /// Key reservations, on the writer.
    Reservation,
}

impl PoolPurpose {
    /// The purpose as `m-db-port` spells it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Application => "application",
            Self::Reservation => "reservation",
        }
    }
}

/// One reading of a pool's own bookkeeping. Its fields may describe instants a
/// moment apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PoolMeasurements {
    /// How many connections the pool is configured to keep open.
    pub min_size: usize,
    /// How many connections the pool is configured to hold at most.
    pub max_size: usize,
    /// The connections the pool holds now: leased, idle or being established.
    /// Less the idle ones, it is no count of connections at work.
    pub managed: usize,
    /// The connections open and leased to nobody.
    pub idle: usize,
    /// The callers waiting for a connection, one whose budget has run out
    /// included until it leaves the queue.
    pub waiting: usize,
}

/// What reading a pool came to.
#[derive(Debug)]
pub enum PoolSample {
    Available {
        measurements: PoolMeasurements,
        /// Whether the pool's route has been proved, read with the
        /// measurements because it can change while the source stays the same.
        readiness: RouteReadiness,
    },
    /// The pool could not be read this time. A later sample may succeed.
    Unavailable(Box<dyn Error + Send + Sync>),
    /// The runtime has closed, and every later sample says so too.
    Detached,
}

/// A read-only view of one pool, the same object for as long as its runtime
/// is open and after. It keeps no connection open and neither the pool nor its
/// credentials alive.
pub trait PoolMetricsSource: Send + Sync + 'static {
    /// The route whose pool this reads.
    fn route(&self) -> Route;

    fn purpose(&self) -> PoolPurpose;

    /// Reads the pool now, running no statement and taking no connection. The
    /// reader chooses when: nothing samples a pool on its own.
    fn sample(&self) -> PoolSample;
}
