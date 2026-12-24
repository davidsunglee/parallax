//! What `Telemetry` tells a `log` logger in a process that has set no `tracing`
//! subscriber.
#![cfg(feature = "log-bridge")]

mod common;

use std::sync::Mutex;

use common::{adapter, binding, database, drained, model};
use log::{Level, LevelFilter, Log, Metadata, Record};
use parallax::{Database, Readable as _, ScopedDatabase, Wire};
use parallax_postgres::PostgresAdapter;
use parallax_telemetry::{LIFECYCLE_TARGET, RESOURCES_TARGET, Telemetry};

/// Keeps the level and the text of what is written with either target, or with one
/// `tracing` itself writes of a span with.
struct Lines(Mutex<Vec<(Level, String)>>);

impl Log for Lines {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        let target = metadata.target();
        [LIFECYCLE_TARGET, RESOURCES_TARGET].contains(&target) || target.starts_with("tracing")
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
    let telemetry = Telemetry::builder().database("orders").build();
    Database::connect(adapter, model(), binding())
        .add_lifecycle_provider(telemetry)
        .await
        .unwrap()
        .using_database_login()
}

/// Asserts that the lines so far are one for each of `expected`, at its level,
/// starting as it says and holding each of its fields and the Database's name.
fn assert_told(expected: &[(Level, &str, &[&str])]) {
    let lines = taken();
    assert_eq!(lines.len(), expected.len(), "{lines:#?}");
    for ((level, line), (at, start, fields)) in lines.iter().zip(expected) {
        assert_eq!(level, at, "{line}");
        assert!(line.starts_with(start), "{start}: {line}");
        for field in ["parallax.database=\"orders\""].iter().chain(*fields) {
            assert!(line.contains(field), "{field}: {line}");
        }
    }
}

#[tokio::test]
async fn a_logger_is_given_the_records_of_operations_and_of_a_reader_and_no_line_of_a_span() {
    log::set_logger(&LINES).unwrap();
    log::set_max_level(LevelFilter::Trace);
    let database = database().await;
    let db = told(adapter(&database)).await;

    let mut wallets = db.stream(Wire::query("Wallet")).page_size(1);
    let (delivered, ended) = drained(&mut wallets).await;
    assert_eq!((delivered.len(), ended.is_none()), (2, true));
    assert_told(&[(
        Level::Info,
        "stream exhausted",
        &["parallax.execution_id=", "parallax.stream_batches=2"],
    )]);

    database.query("drop table px.wallet").await;
    db.find(Wire::query("Wallet")).await.unwrap_err();
    assert_told(&[
        (
            Level::Debug,
            "database call failed",
            &[
                "parallax.execution_id=",
                "db.response.status_code=\"42P01\"",
            ],
        ),
        (
            Level::Error,
            "read failed",
            &["parallax.execution_id=", "parallax.database_calls=1"],
        ),
    ]);

    let unreachable = PostgresAdapter::builder(database.endpoint())
        .reader(database.unreachable_reader_endpoint())
        .build();
    told(unreachable).await;
    assert_told(&[(
        Level::Warn,
        "",
        &[
            "parallax.route=\"reader\"",
            "parallax.readiness=\"pending\"",
        ],
    )]);
}
