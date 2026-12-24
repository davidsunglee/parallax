//! Telemetry of the work a Parallax Database does: log records, spans and
//! metrics, from one [`LifecycleProvider`] an application adds as it connects.
//!
//! It decides nothing about where they go. The application installs its own
//! `tracing` subscriber and `metrics` recorder, and a signal nobody installed
//! one for goes nowhere.

#[cfg(feature = "tracing")]
mod ending;
#[cfg(any(feature = "metrics", feature = "tracing"))]
mod handler;
#[cfg(any(feature = "metrics", feature = "tracing"))]
mod invocation;
#[cfg(feature = "tracing")]
mod logs;
#[cfg(feature = "metrics")]
mod measurements;
#[cfg(feature = "tracing")]
mod query_text;
#[cfg(feature = "tracing")]
mod spans;
#[cfg(feature = "tracing")]
mod trace;

#[cfg(any(feature = "metrics", feature = "tracing"))]
use std::sync::Arc;

#[cfg(feature = "tracing")]
use parallax::ResourceReport;
use parallax::{BoxError, LifecycleHandler, LifecycleProvider, RootExecution};
#[cfg(feature = "metrics")]
use parallax::{PoolMetricsSource, PoolObservation};

/// The `tracing` target of every span, and of every log record of what an
/// operation did.
#[cfg(feature = "tracing")]
pub const LIFECYCLE_TARGET: &str = "parallax::lifecycle";

/// The `tracing` target of every log record of a problem met in releasing a
/// connection, or of a reader's readiness.
#[cfg(feature = "tracing")]
pub const RESOURCES_TARGET: &str = "parallax::resources";

/// A [`LifecycleProvider`] that writes log records, opens spans and records
/// metrics. Each signal is on unless the builder switches it off, and none ever
/// holds a bind value.
///
/// ```
/// use parallax_telemetry::Telemetry;
///
/// let everything = Telemetry::new();
/// let quieter = Telemetry::builder()
///     .database("orders")
///     .logs(false)
///     .statement_text(false)
///     .build();
/// ```
#[derive(Debug)]
pub struct Telemetry {
    #[cfg(feature = "tracing")]
    trace: trace::Settings,
    #[cfg(feature = "metrics")]
    measurements: Option<Arc<measurements::Measurements>>,
}

impl Telemetry {
    /// Every signal of a Database named `default`, showing the text of
    /// statements and not that of failures.
    #[must_use]
    pub fn new() -> Self {
        Self::builder().build()
    }

    #[must_use]
    pub fn builder() -> TelemetryBuilder {
        TelemetryBuilder {
            #[cfg(any(feature = "metrics", feature = "tracing"))]
            database: Arc::from("default"),
            #[cfg(feature = "tracing")]
            logs: true,
            #[cfg(feature = "tracing")]
            spans: true,
            #[cfg(feature = "tracing")]
            disclosure: trace::Disclosure {
                statement_text: true,
                failure_text: false,
            },
            #[cfg(feature = "metrics")]
            metrics: true,
        }
    }
}

#[cfg(feature = "metrics")]
impl Telemetry {
    /// What sets the gauges of the connection pools, to be taken before the
    /// `Database` consumes this provider.
    #[must_use]
    pub fn pool_gauges(&self) -> PoolGauges {
        PoolGauges {
            measurements: self.measurements.clone(),
        }
    }
}

/// Sets the gauges of a `Database`'s connection pools, whenever the application
/// asks. Nothing else sets them, so an application that wants them calls
/// [`record`](Self::record) as it answers a scrape or on an interval of its own.
///
/// ```
/// # let telemetry = parallax_telemetry::Telemetry::new();
/// let gauges = telemetry.pool_gauges();
/// // Once the `Database` has the provider, each time the gauges are wanted:
/// gauges.record();
/// ```
#[cfg(feature = "metrics")]
#[derive(Debug, Clone)]
pub struct PoolGauges {
    measurements: Option<Arc<measurements::Measurements>>,
}

#[cfg(feature = "metrics")]
impl PoolGauges {
    /// Sets the five gauges of each pool to what it holds now. A pool that cannot
    /// be read keeps the values it had. It does nothing once the `Database` has
    /// closed, or where the [`Telemetry`] records no metrics.
    pub fn record(&self) {
        if let Some(measurements) = &self.measurements {
            measurements.record_pools();
        }
    }
}

impl Default for Telemetry {
    fn default() -> Self {
        Self::new()
    }
}

/// Which signals a [`Telemetry`] gives, and what the text in them may say.
#[derive(Debug, Clone)]
pub struct TelemetryBuilder {
    #[cfg(any(feature = "metrics", feature = "tracing"))]
    database: Arc<str>,
    #[cfg(feature = "tracing")]
    logs: bool,
    #[cfg(feature = "tracing")]
    spans: bool,
    #[cfg(feature = "tracing")]
    disclosure: trace::Disclosure,
    #[cfg(feature = "metrics")]
    metrics: bool,
}

impl TelemetryBuilder {
    /// The name every signal gives the Database as `parallax.database`,
    /// `default` unless set. It is a role the application chooses, such as
    /// `orders`, which every process that plays it shares, and not what Postgres
    /// calls the database. An application with several `Database`s names each:
    /// two that share a name share their metrics, and the last to set a gauge
    /// wins. Each name is a series of its own of every metric, so one made for
    /// each tenant multiplies them.
    #[cfg(any(feature = "metrics", feature = "tracing"))]
    #[must_use]
    pub fn database(mut self, name: &str) -> Self {
        self.database = Arc::from(name);
        self
    }

    /// Whether to write log records, `true` unless set.
    #[cfg(feature = "tracing")]
    #[must_use]
    pub fn logs(mut self, on: bool) -> Self {
        self.logs = on;
        self
    }

    /// Whether to open spans, `true` unless set. An operation that begins where no
    /// `tracing` subscriber is current has none either way.
    #[cfg(feature = "tracing")]
    #[must_use]
    pub fn spans(mut self, on: bool) -> Self {
        self.spans = on;
        self
    }

    /// Whether to record metrics, `true` unless set.
    #[cfg(feature = "metrics")]
    #[must_use]
    pub fn metrics(mut self, on: bool) -> Self {
        self.metrics = on;
        self
    }

    /// Whether the span of an invocation holds its SQL, `true` unless set. A
    /// value stands in it as a placeholder, and its names are those of the
    /// schema.
    #[cfg(feature = "tracing")]
    #[must_use]
    pub fn statement_text(mut self, shown: bool) -> Self {
        self.disclosure.statement_text = shown;
        self
    }

    /// Whether spans and log records hold the message and the cause chain of a
    /// failure, `false` unless set. They may repeat stored values the database
    /// reported.
    #[cfg(feature = "tracing")]
    #[must_use]
    pub fn failure_text(mut self, shown: bool) -> Self {
        self.disclosure.failure_text = shown;
        self
    }

    #[must_use]
    pub fn build(self) -> Telemetry {
        Telemetry {
            #[cfg(feature = "tracing")]
            trace: trace::Settings {
                database: Arc::clone(&self.database),
                logs: self.logs,
                spans: self.spans,
                disclosure: self.disclosure,
            },
            #[cfg(feature = "metrics")]
            measurements: self
                .metrics
                .then(|| Arc::new(measurements::Measurements::of(self.database))),
        }
    }
}

#[cfg(any(feature = "metrics", feature = "tracing"))]
impl LifecycleProvider for Telemetry {
    fn open(&self, _: &RootExecution) -> Result<Option<Box<dyn LifecycleHandler>>, BoxError> {
        let handler = handler::RootHandler::new(
            #[cfg(feature = "tracing")]
            self.trace.open(),
            #[cfg(feature = "metrics")]
            self.measurements
                .clone()
                .inspect(|metrics| metrics.describe()),
        );
        Ok(handler.map(|handler| Box::new(handler) as Box<dyn LifecycleHandler>))
    }

    #[cfg(feature = "tracing")]
    fn report_resource(&self, report: &ResourceReport) {
        if self.trace.logs {
            logs::write_report(&self.trace.database, *report);
        }
    }

    #[cfg(feature = "metrics")]
    fn observe_pool(
        &self,
        source: Arc<dyn PoolMetricsSource>,
    ) -> Result<Option<PoolObservation>, BoxError> {
        Ok(self
            .measurements
            .as_ref()
            .map(|measurements| measurements.observe(source)))
    }
}

/// With no signal compiled in there is nothing to observe for.
#[cfg(not(any(feature = "metrics", feature = "tracing")))]
impl LifecycleProvider for Telemetry {
    fn open(&self, _: &RootExecution) -> Result<Option<Box<dyn LifecycleHandler>>, BoxError> {
        Ok(None)
    }
}
