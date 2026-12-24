use std::sync::{Arc, Once, OnceLock, PoisonError, RwLock, Weak};

use metrics::{
    Gauge, Histogram, Key, Level, Metadata, SharedString, Unit, counter, describe_counter,
    describe_gauge, describe_histogram, histogram, labels, with_recorder,
};
use parallax::{
    AcquisitionFinished, AcquisitionOutcome, AcquisitionReason, DatabaseCallKind, ExecutionEvent,
    PoolMeasurements, PoolMetricsSource, PoolObservation, PoolPurpose, PoolSample, ReadPurpose,
    ReleaseFinished, Route,
};

use crate::invocation::{FinishedCall, call_outcome};

const DATABASE_CALLS: &str = "parallax.database_calls";
const INVOCATION_DURATION: &str = "parallax.database_invocation.duration";
const WAIT_TIME: &str = "parallax.connection_pool.wait_time";
const USE_TIME: &str = "parallax.connection_pool.use_time";

struct PoolGauge {
    name: &'static str,
    meaning: &'static str,
    reads: fn(&PoolMeasurements) -> usize,
}

const POOL_GAUGES: [PoolGauge; 5] = [
    PoolGauge {
        name: "parallax.connection_pool.min_size",
        meaning: "Connections the pool is configured to keep open",
        reads: |pool| pool.min_size,
    },
    PoolGauge {
        name: "parallax.connection_pool.max_size",
        meaning: "Connections the pool is configured to hold at most",
        reads: |pool| pool.max_size,
    },
    PoolGauge {
        name: "parallax.connection_pool.managed",
        meaning: "Connections the pool holds: leased, idle or being established",
        reads: |pool| pool.managed,
    },
    PoolGauge {
        name: "parallax.connection_pool.idle",
        meaning: "Connections open and leased to nobody",
        reads: |pool| pool.idle,
    },
    PoolGauge {
        name: "parallax.connection_pool.waiting",
        meaning: "Callers waiting for a connection",
        reads: |pool| pool.waiting,
    },
];

/// What a metric registered by its key says of itself, as the macros of
/// `metrics` say it of the others.
static METADATA: Metadata<'static> =
    Metadata::new(module_path!(), Level::INFO, Some(module_path!()));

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

    fn of(source: &dyn PoolMetricsSource) -> Self {
        Self {
            route: Some(source.route()),
            purpose: source.purpose(),
        }
    }

    /// The pool's position among all there may be.
    const fn position(self) -> usize {
        let route = match self.route {
            None => 0,
            Some(Route::Writer) => 1,
            Some(Route::Reader) => 2,
        };
        match self.purpose {
            PoolPurpose::Application => route,
            PoolPurpose::Reservation => POOL_ROUTES + route,
        }
    }
}

/// How many routes a pool may be of, not knowing it included.
const POOL_ROUTES: usize = 3;

/// Every reason an acquisition may fail for, by [`failure_position`].
const FAILURE_REASONS: [AcquisitionReason; 8] = [
    AcquisitionReason::Timeout,
    AcquisitionReason::QueueRejected,
    AcquisitionReason::Closed,
    AcquisitionReason::Unavailable,
    AcquisitionReason::PreparationFailed,
    AcquisitionReason::AuthorizationFailed,
    AcquisitionReason::AuthenticationRefused,
    AcquisitionReason::CredentialsRefused,
];

/// The position of `reason` in [`FAILURE_REASONS`].
const fn failure_position(reason: AcquisitionReason) -> usize {
    match reason {
        AcquisitionReason::Timeout => 0,
        AcquisitionReason::QueueRejected => 1,
        AcquisitionReason::Closed => 2,
        AcquisitionReason::Unavailable => 3,
        AcquisitionReason::PreparationFailed => 4,
        AcquisitionReason::AuthorizationFailed => 5,
        AcquisitionReason::AuthenticationRefused => 6,
        AcquisitionReason::CredentialsRefused => 7,
    }
}

/// The keys of one pool's metrics. A key is kept and no handle, which would stay
/// with the recorder installed as it was made.
#[derive(Debug)]
struct PoolMetrics {
    /// In the order of [`POOL_GAUGES`].
    gauges: [Key; POOL_GAUGES.len()],
    use_time: Key,
    acquired: Key,
    /// In the order of [`FAILURE_REASONS`].
    failed: [Key; FAILURE_REASONS.len()],
}

impl PoolMetrics {
    fn of(database: &SharedString, pool: PoolKey) -> Self {
        let labels = labels!(
            "parallax.database" => database.clone(),
            "parallax.route" => pool.route.map_or("unknown", Route::name),
            "parallax.pool_purpose" => pool.purpose.name()
        );
        Self {
            gauges: POOL_GAUGES.map(|gauge| Key::from_parts(gauge.name, &labels)),
            use_time: Key::from_parts(USE_TIME, &labels),
            acquired: Key::from_parts(
                WAIT_TIME,
                labels!(&labels, "parallax.outcome" => "acquired"),
            ),
            failed: FAILURE_REASONS.map(|reason| {
                let labels = labels!(
                    &labels,
                    "parallax.outcome" => "failed",
                    "parallax.acquisition_reason" => reason.name()
                );
                Key::from_parts(WAIT_TIME, labels)
            }),
        }
    }

    /// How long an acquisition took that ended in `outcome`.
    fn wait_time(&self, outcome: AcquisitionOutcome<'_>) -> Histogram {
        histogram_of(match outcome {
            AcquisitionOutcome::Acquired(_) => &self.acquired,
            AcquisitionOutcome::Failed(failure) => &self.failed[failure_position(failure.reason())],
        })
    }
}

fn histogram_of(key: &Key) -> Histogram {
    with_recorder(|recorder| recorder.register_histogram(key, &METADATA))
}

fn gauge_of(key: &Key) -> Gauge {
    with_recorder(|recorder| recorder.register_gauge(key, &METADATA))
}

/// The metrics of one Database, given to whichever recorder is installed as
/// each is recorded.
#[derive(Debug)]
pub(crate) struct Measurements {
    database: SharedString,
    /// By [`PoolKey::position`], each made as its pool is first observed.
    pools: [OnceLock<PoolMetrics>; 2 * POOL_ROUTES],
    sources: RwLock<Vec<Weak<dyn PoolMetricsSource>>>,
    described: Once,
}

impl Measurements {
    pub(crate) fn of(database: Arc<str>) -> Self {
        Self {
            database: SharedString::from(database),
            pools: [const { OnceLock::new() }; 2 * POOL_ROUTES],
            sources: RwLock::default(),
            described: Once::new(),
        }
    }

    fn pool(&self, pool: PoolKey) -> &PoolMetrics {
        self.pools[pool.position()].get_or_init(|| PoolMetrics::of(&self.database, pool))
    }

    /// Has [`Self::record_pools`] read `source` for as long as the observation is
    /// held.
    pub(crate) fn observe(&self, source: Arc<dyn PoolMetricsSource>) -> PoolObservation {
        self.pool(PoolKey::of(source.as_ref()));
        let mut sources = self.sources.write().unwrap_or_else(PoisonError::into_inner);
        sources.push(Arc::downgrade(&source));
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
            for gauge in POOL_GAUGES {
                describe_gauge!(gauge.name, Unit::Count, gauge.meaning);
            }
        });
    }

    pub(crate) fn acquired(&self, pool: PoolKey, acquisition: &AcquisitionFinished<'_>) {
        self.pool(pool)
            .wait_time(acquisition.outcome())
            .record(acquisition.duration());
    }

    pub(crate) fn released(&self, pool: PoolKey, release: &ReleaseFinished<'_>) {
        histogram_of(&self.pool(pool).use_time).record(release.hold_duration());
    }

    /// Counts a Database Call, and times its invocation where it is the last one.
    pub(crate) fn call_finished(&self, kind: DatabaseCallKind, finished: &FinishedCall<'_>) {
        let kind = kind.name();
        counter!(
            DATABASE_CALLS,
            "parallax.database" => self.database.clone(),
            "parallax.call_kind" => kind,
            "parallax.outcome" => call_outcome(finished.call.outcome())
        )
        .increment(1);
        if let Some(invocation) = finished.ended {
            histogram!(
                INVOCATION_DURATION,
                "parallax.database" => self.database.clone(),
                "parallax.call_kind" => kind,
                "parallax.outcome" => invocation.outcome
            )
            .record(finished.call.duration());
        }
    }

    /// Sets the gauges of every pool still observed.
    pub(crate) fn record_pools(&self) {
        let sources = self.sources.read().unwrap_or_else(PoisonError::into_inner);
        sources
            .iter()
            .filter_map(Weak::upgrade)
            .for_each(|source| self.set_gauges(source.as_ref()));
    }

    /// Sets each gauge of the pool `source` reads, where it can be read.
    fn set_gauges(&self, source: &dyn PoolMetricsSource) {
        if let PoolSample::Available { measurements, .. } = source.sample() {
            self.describe();
            let pool = self.pool(PoolKey::of(source));
            for (key, gauge) in pool.gauges.iter().zip(POOL_GAUGES) {
                let connections = (gauge.reads)(&measurements);
                gauge_of(key).set(u32::try_from(connections).unwrap_or(u32::MAX));
            }
        }
    }
}
