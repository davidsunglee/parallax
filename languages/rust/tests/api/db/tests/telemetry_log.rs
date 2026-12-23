//! What `Telemetry` tells a `log` logger in a process that has set no `tracing`
//! subscriber.

mod common;

use std::sync::Mutex;

use common::{adapter, binding, database, model};
use log::{LevelFilter, Log, Metadata, Record};
use parallax::{Database, Readable as _, Wire};
use parallax_telemetry::{LIFECYCLE_TARGET, Telemetry};

/// Keeps what is written with the target of an operation's records.
struct Lines(Mutex<Vec<String>>);

impl Log for Lines {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        metadata.target() == LIFECYCLE_TARGET
    }

    fn log(&self, record: &Record<'_>) {
        if self.enabled(record.metadata()) {
            self.0.lock().unwrap().push(record.args().to_string());
        }
    }

    fn flush(&self) {}
}

static LINES: Lines = Lines(Mutex::new(Vec::new()));

#[tokio::test]
async fn a_logger_is_told_how_each_span_ended() {
    log::set_logger(&LINES).unwrap();
    log::set_max_level(LevelFilter::Info);
    let database = database().await;
    let telemetry = Telemetry::builder().failure_text(true).build();
    let db = Database::connect(adapter(&database), model(), binding())
        .add_lifecycle_provider(telemetry)
        .await
        .unwrap()
        .using_database_login();
    database.query("drop table px.wallet").await;
    db.find(Wire::query("Wallet")).await.unwrap_err();
    let lines = LINES.0.lock().unwrap();
    let told = |span: &str, field: &str| {
        let added = format!("{span}; {field}=");
        lines.iter().any(|line| line.starts_with(&added))
    };
    for (span, field) in [
        ("parallax.acquisition", "parallax.route"),
        ("parallax.acquisition", "parallax.duration_ns"),
        ("parallax.database_call", "db.response.status_code"),
        ("parallax.release", "parallax.hold_duration_ns"),
        ("parallax.read", "parallax.outcome"),
        ("parallax.read", "exception.message"),
    ] {
        assert!(told(span, field), "{span} {field}: {lines:#?}");
    }
    let summary = |line: &String| line.starts_with("read failed");
    assert_eq!(lines.iter().filter(|line| summary(line)).count(), 1);
}
