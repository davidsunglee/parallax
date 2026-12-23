//! What `Telemetry` tells a `log` logger in a process that has set no `tracing`
//! subscriber.
#![cfg(feature = "log-bridge")]

mod common;

use std::sync::Mutex;

use common::{TestDatabase, adapter, binding, database, drained, model};
use log::{Level, LevelFilter, Log, Metadata, Record};
use parallax::{Database, Readable as _, ScopedDatabase, Wire};
use parallax_postgres::PostgresAdapter;
use parallax_telemetry::{LIFECYCLE_TARGET, RESOURCES_TARGET, Telemetry};

/// Keeps the level and the text of what is written with either target.
struct Lines(Mutex<Vec<(Level, String)>>);

impl Log for Lines {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        [LIFECYCLE_TARGET, RESOURCES_TARGET].contains(&metadata.target())
    }

    fn log(&self, record: &Record<'_>) {
        if self.enabled(record.metadata()) {
            let line = (record.level(), record.args().to_string());
            self.0.lock().unwrap().push(line);
        }
    }

    fn flush(&self) {}
}

static LINES: Lines = Lines(Mutex::new(Vec::new()));

/// The lines so far, which it forgets.
fn taken() -> Vec<(Level, String)> {
    std::mem::take(&mut *LINES.0.lock().unwrap())
}

async fn told(adapter: PostgresAdapter) -> ScopedDatabase {
    let telemetry = Telemetry::builder().failure_text(true).build();
    Database::connect(adapter, model(), binding())
        .add_lifecycle_provider(telemetry)
        .await
        .unwrap()
        .using_database_login()
}

#[tokio::test]
async fn a_logger_is_told_of_spans_as_they_open_and_end_and_of_a_reader_s_readiness() {
    log::set_logger(&LINES).unwrap();
    log::set_max_level(LevelFilter::Info);
    let database = database().await;
    let db = told(adapter(&database)).await;
    a_stream_opens(&db).await;
    a_failed_read_ends(&database, &db).await;
    a_reader_is_out_of_reach(&database).await;
}

async fn a_stream_opens(db: &ScopedDatabase) {
    let mut wallets = db.stream(Wire::query("Wallet")).page_size(1);
    let (delivered, ended) = drained(&mut wallets).await;
    assert_eq!((delivered.len(), ended.is_none()), (2, true));
    let edition = format!("parallax.edition=\"{}\"", wallets.edition().unwrap());
    let opened = [
        "parallax.target=Wallet",
        "parallax.purpose=\"wire\"",
        "parallax.batch_size=1",
        &edition,
    ];
    let lines = taken();
    let opening = |(level, line): &(Level, String)| {
        *level == Level::Info
            && line.starts_with("parallax.stream; ")
            && opened.iter().all(|field| line.contains(field))
    };
    assert!(lines.iter().any(opening), "{lines:#?}");
}

async fn a_failed_read_ends(database: &TestDatabase, db: &ScopedDatabase) {
    database.query("drop table px.wallet").await;
    db.find(Wire::query("Wallet")).await.unwrap_err();
    let lines = taken();
    let added = |span: &str, field: &str| {
        let start = format!("{span}; {field}=");
        lines.iter().any(|(_, line)| line.starts_with(&start))
    };
    for (span, field) in [
        ("parallax.acquisition", "parallax.route"),
        ("parallax.acquisition", "parallax.duration_ns"),
        ("parallax.database_invocation", "db.response.status_code"),
        ("parallax.release", "parallax.hold_duration_ns"),
        ("parallax.read", "parallax.outcome"),
        ("parallax.read", "exception.message"),
    ] {
        assert!(added(span, field), "{span} {field}: {lines:#?}");
    }
    let summaries = lines
        .iter()
        .filter(|(_, line)| line.starts_with("read failed"));
    assert_eq!(summaries.count(), 1);
}

async fn a_reader_is_out_of_reach(database: &TestDatabase) {
    let unreachable = PostgresAdapter::builder(database.endpoint())
        .reader(database.unreachable_reader_endpoint())
        .build();
    told(unreachable).await;
    let lines = taken();
    let [(level, line)] = &lines[..] else {
        panic!("one report: {lines:#?}");
    };
    assert_eq!(*level, Level::Warn);
    for field in [
        "parallax.route=\"reader\"",
        "parallax.readiness=\"pending\"",
    ] {
        assert!(line.contains(field), "{field}: {line}");
    }
}
