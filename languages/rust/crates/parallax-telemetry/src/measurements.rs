use std::sync::{Arc, Once, PoisonError, RwLock, Weak};

use metrics::{
    Unit, counter, describe_counter, describe_gauge, describe_histogram, gauge, histogram,
};
use parallax::{
    AcquisitionFinished, AcquisitionOutcome, ExecutionEvent, PoolMetricsSource, PoolObservation,
    PoolPurpose, PoolSample, ReadPurpose, ReleaseFinished, Route,
};

use crate::handler::{FinishedCall, call_outcome};

const DATABASE_CALLS: &str = "parallax.database_calls";
const INVOCATION_DURATION: &str = "db.client.operation.duration";
const WAIT_TIME: &str = "db.client.connection.wait_time";
const USE_TIME: &str = "db.client.connection.use_time";
const POOL_MIN_SIZE: &str = "parallax.connection_pool.min_size";
const POOL_MAX_SIZE: &str = "db.client.connection.max";
const POOL_MANAGED: &str = "parallax.connection_pool.managed";
const POOL_IDLE: &str = "parallax.connection_pool.idle";
const POOL_WAITING: &str = "db.client.connection.pending_requests";

/// The pool a connection is asked of: which route's, once that is known, and
/// which of the route's.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PoolKey {
    pub(crate) route: Option<Route>,
    purpose: PoolPurpose,
}

impl PoolKey {
    /// The pool that serves the activity `event` starts, if it acquires a
    /// connection. No route is known before one is acquired.
    pub(crate) fn opened_by(event: &ExecutionEvent<'_>) -> Self {
        let reserves = matches!(
            event,
            ExecutionEvent::ReadStarted(read) if read.purpose() == ReadPurpose::Reservation
        );
        Self {
            route: None,
            purpose: if reserves {
                PoolPurpose::Reservation
            } else {
                PoolPurpose::Application
            },
        }
    }

    fn route_name(self) -> &'static str {
        self.route.map_or("unknown", Route::name)
    }
}

/// The metrics of one Database, given to whichever recorder is installed as
/// each is recorded.
#[derive(Debug, Default)]
pub(crate) struct Measurements {
    pools: RwLock<Vec<Weak<dyn PoolMetricsSource>>>,
    described: Once,
}

impl Measurements {
    /// Samples `source` from here on, for as long as the observation is held.
    pub(crate) fn observe(&self, source: Arc<dyn PoolMetricsSource>) -> PoolObservation {
        let mut pools = self.pools.write().unwrap_or_else(PoisonError::into_inner);
        pools.push(Arc::downgrade(&source));
        PoolObservation::new(source)
    }

    /// Gives the recorder each metric's unit and meaning, once.
    pub(crate) fn describe(&self) {
        self.described.call_once(|| {
            describe_counter!(
                DATABASE_CALLS,
                Unit::Count,
                "Statements presented to the database"
            );
            for (name, meaning) in [
                (
                    INVOCATION_DURATION,
                    "How long the database took to answer an invocation",
                ),
                (
                    WAIT_TIME,
                    "How long an operation took to get a connection, or to fail to",
                ),
                (USE_TIME, "How long an operation held a connection"),
            ] {
                describe_histogram!(name, Unit::Seconds, meaning);
            }
            for (name, meaning) in [
                (
                    POOL_MIN_SIZE,
                    "Connections the pool is configured to keep open",
                ),
                (
                    POOL_MAX_SIZE,
                    "Connections the pool is configured to hold at most",
                ),
                (
                    POOL_MANAGED,
                    "Connections the pool holds: leased, idle or being established",
                ),
                (POOL_IDLE, "Connections open and leased to nobody"),
                (POOL_WAITING, "Callers waiting for a connection"),
            ] {
                describe_gauge!(name, Unit::Count, meaning);
            }
        });
    }

    pub(crate) fn acquired(&self, pool: PoolKey, acquisition: &AcquisitionFinished<'_>) {
        let outcome = match acquisition.outcome() {
            AcquisitionOutcome::Acquired(_) => "acquired",
            AcquisitionOutcome::Failed(failure) => failure.reason().name(),
        };
        histogram!(
            WAIT_TIME,
            "route" => pool.route_name(),
            "purpose" => pool.purpose.name(),
            "outcome" => outcome
        )
        .record(acquisition.duration());
        self.refresh(pool);
    }

    pub(crate) fn released(&self, pool: PoolKey, release: &ReleaseFinished<'_>) {
        histogram!(
            USE_TIME,
            "route" => pool.route_name(),
            "purpose" => pool.purpose.name()
        )
        .record(release.hold_duration());
        self.refresh(pool);
    }

    /// Sets the gauges of `pool` as it stands, or of each route's pool that it
    /// may have been where the route is not known.
    fn refresh(&self, pool: PoolKey) {
        let pools = self.pools.read().unwrap_or_else(PoisonError::into_inner);
        pools
            .iter()
            .filter_map(Weak::upgrade)
            .filter(|source| source.purpose() == pool.purpose)
            .filter(|source| pool.route.is_none_or(|route| source.route() == route))
            .for_each(|source| set_gauges(source.as_ref()));
    }
}

/// Counts a Database Call, and times its invocation with the first of its calls.
pub(crate) fn call_finished(finished: &FinishedCall<'_>) {
    let kind = finished.kind.name();
    let outcome = call_outcome(finished.call.outcome());
    counter!(DATABASE_CALLS, "kind" => kind, "outcome" => outcome).increment(1);
    if finished.times_invocation {
        histogram!(INVOCATION_DURATION, "kind" => kind).record(finished.call.duration());
    }
}

/// Sets each gauge of the pool `source` reads, where it can be read.
fn set_gauges(source: &dyn PoolMetricsSource) {
    if let PoolSample::Available { measurements, .. } = source.sample() {
        for (name, connections) in [
            (POOL_MIN_SIZE, measurements.min_size),
            (POOL_MAX_SIZE, measurements.max_size),
            (POOL_MANAGED, measurements.managed),
            (POOL_IDLE, measurements.idle),
            (POOL_WAITING, measurements.waiting),
        ] {
            gauge!(
                name,
                "route" => source.route().name(),
                "purpose" => source.purpose().name()
            )
            .set(u32::try_from(connections).unwrap_or(u32::MAX));
        }
    }
}
