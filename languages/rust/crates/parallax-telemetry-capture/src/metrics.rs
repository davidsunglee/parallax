use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use metrics::{
    Counter, CounterFn, Gauge, GaugeFn, Histogram, HistogramFn, Key, KeyName, LocalRecorderGuard,
    Metadata, Recorder, SharedString, Unit, set_default_local_recorder,
};

/// A recorder that keeps every value given to it. A clone shares them. A metric
/// is named with its labels in the order it states them, as in
/// `waiting{route=writer}`.
#[derive(Debug, Clone, Default)]
pub struct MetricsCapture(Arc<Mutex<Captured>>);

#[derive(Debug, Default)]
struct Captured {
    units: BTreeMap<String, Option<Unit>>,
    registered: BTreeSet<String>,
    values: BTreeMap<String, Vec<f64>>,
}

impl MetricsCapture {
    /// Makes this the current thread's recorder until the guard is dropped.
    #[must_use]
    pub fn install(&self) -> LocalRecorderGuard<'_> {
        set_default_local_recorder(self)
    }

    fn captured(&self) -> MutexGuard<'_, Captured> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The unit of each metric described, by name.
    #[must_use]
    pub fn units(&self) -> BTreeMap<String, Option<Unit>> {
        self.captured().units.clone()
    }

    /// Each metric a handle was asked for, whether or not anything was recorded
    /// of it, in order of name.
    #[must_use]
    pub fn registered(&self) -> BTreeSet<String> {
        self.captured().registered.clone()
    }

    /// Each metric something was recorded of, in order of name.
    #[must_use]
    pub fn names(&self) -> Vec<String> {
        self.captured().values.keys().cloned().collect()
    }

    /// Every value recorded of the metric `name`, in order: each increment of a
    /// counter, each setting of a gauge.
    #[must_use]
    pub fn values(&self, name: &str) -> Vec<f64> {
        let captured = self.captured();
        captured.values.get(name).cloned().unwrap_or_default()
    }

    fn metric(&self, key: &Key) -> Arc<Metric> {
        let labels: Vec<String> = key
            .labels()
            .map(|label| format!("{}={}", label.key(), label.value()))
            .collect();
        let mut name = key.name().to_owned();
        if !labels.is_empty() {
            let _ = write!(name, "{{{}}}", labels.join(","));
        }
        self.captured().registered.insert(name.clone());
        Arc::new(Metric {
            name,
            capture: self.clone(),
        })
    }

    fn describe(&self, name: &KeyName, unit: Option<Unit>) {
        let name = name.as_str().to_owned();
        self.captured().units.insert(name, unit);
    }
}

impl Recorder for MetricsCapture {
    fn describe_counter(&self, name: KeyName, unit: Option<Unit>, _: SharedString) {
        self.describe(&name, unit);
    }

    fn describe_gauge(&self, name: KeyName, unit: Option<Unit>, _: SharedString) {
        self.describe(&name, unit);
    }

    fn describe_histogram(&self, name: KeyName, unit: Option<Unit>, _: SharedString) {
        self.describe(&name, unit);
    }

    fn register_counter(&self, key: &Key, _: &Metadata<'_>) -> Counter {
        Counter::from_arc(self.metric(key))
    }

    fn register_gauge(&self, key: &Key, _: &Metadata<'_>) -> Gauge {
        Gauge::from_arc(self.metric(key))
    }

    fn register_histogram(&self, key: &Key, _: &Metadata<'_>) -> Histogram {
        Histogram::from_arc(self.metric(key))
    }
}

struct Metric {
    name: String,
    capture: MetricsCapture,
}

impl Metric {
    fn keep(&self, value: f64) {
        let mut captured = self.capture.captured();
        let values = captured.values.entry(self.name.clone()).or_default();
        values.push(value);
    }
}

impl CounterFn for Metric {
    fn increment(&self, value: u64) {
        self.keep(f64::from(u32::try_from(value).unwrap_or(u32::MAX)));
    }

    fn absolute(&self, value: u64) {
        CounterFn::increment(self, value);
    }
}

impl GaugeFn for Metric {
    fn increment(&self, value: f64) {
        self.keep(value);
    }

    fn decrement(&self, value: f64) {
        self.keep(-value);
    }

    fn set(&self, value: f64) {
        self.keep(value);
    }
}

impl HistogramFn for Metric {
    fn record(&self, value: f64) {
        self.keep(value);
    }
}
