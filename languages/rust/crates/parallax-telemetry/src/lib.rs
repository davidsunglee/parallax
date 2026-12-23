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
#[cfg(feature = "tracing")]
mod logs;
#[cfg(feature = "metrics")]
mod measurements;
#[cfg(feature = "tracing")]
mod spans;
#[cfg(feature = "tracing")]
mod trace;

#[cfg(feature = "metrics")]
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
/// let quieter = Telemetry::builder().logs(false).statement_text(false).build();
/// ```
#[derive(Debug)]
pub struct Telemetry {
    #[cfg(feature = "tracing")]
    trace: trace::Settings,
    #[cfg(feature = "metrics")]
    measurements: Option<Arc<measurements::Measurements>>,
}

impl Telemetry {
    /// Every signal, showing the text of statements and not that of failures.
    #[must_use]
    pub fn new() -> Self {
        Self::builder().build()
    }

    #[must_use]
    pub fn builder() -> TelemetryBuilder {
        TelemetryBuilder {
            #[cfg(feature = "tracing")]
            trace: trace::Settings::default(),
            #[cfg(feature = "metrics")]
            metrics: true,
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
    #[cfg(feature = "tracing")]
    trace: trace::Settings,
    #[cfg(feature = "metrics")]
    metrics: bool,
}

impl TelemetryBuilder {
    /// Whether to write log records, `true` unless set.
    #[cfg(feature = "tracing")]
    #[must_use]
    pub fn logs(mut self, on: bool) -> Self {
        self.trace.logs = on;
        self
    }

    /// Whether to open spans, `true` unless set.
    #[cfg(feature = "tracing")]
    #[must_use]
    pub fn spans(mut self, on: bool) -> Self {
        self.trace.spans = on;
        self
    }

    /// Whether to record metrics, `true` unless set.
    #[cfg(feature = "metrics")]
    #[must_use]
    pub fn metrics(mut self, on: bool) -> Self {
        self.metrics = on;
        self
    }

    /// Whether the span of a Database Call holds its SQL, `true` unless set. A
    /// value stands in it as a placeholder, and its names are those of the
    /// schema.
    #[cfg(feature = "tracing")]
    #[must_use]
    pub fn statement_text(mut self, shown: bool) -> Self {
        self.trace.disclosure.statement_text = shown;
        self
    }

    /// Whether spans and log records hold the message and the cause chain of a
    /// failure, `false` unless set. They may repeat stored values the database
    /// reported.
    #[cfg(feature = "tracing")]
    #[must_use]
    pub fn failure_text(mut self, shown: bool) -> Self {
        self.trace.disclosure.failure_text = shown;
        self
    }

    #[must_use]
    pub fn build(self) -> Telemetry {
        Telemetry {
            #[cfg(feature = "tracing")]
            trace: self.trace,
            #[cfg(feature = "metrics")]
            measurements: self.metrics.then(Arc::default),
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
            logs::write_report(*report);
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
