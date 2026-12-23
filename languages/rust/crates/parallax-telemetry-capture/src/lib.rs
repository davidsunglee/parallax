//! What this thread's spans, log records and metrics hold, for tests that
//! compare them.

mod metrics;
mod trace;

pub use metrics::MetricsCapture;
pub use trace::{CapturedRecord, CapturedSpan, TraceCapture, fields};
