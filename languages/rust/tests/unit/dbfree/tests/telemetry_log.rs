//! What `Telemetry` tells a `log` logger of what a scripted port alone meets, in
//! a process that has set no `tracing` subscriber.

mod observed_reads;
mod scripted_port;

use std::sync::Mutex;

use log::{Level, LevelFilter, Log, Metadata, Record};
use observed_reads::{amend, answering, page_of, read_orders, runtime, stream_orders, transact};
use parallax_core::{
    AccessMode, CleanupCode, DatabaseError, Dialect, LifecycleProvider as _, NativeFailure,
    PortError, ReleaseOutcome, ResourceReport, Route, RouteReadiness, TxnOptions,
};
use parallax_telemetry::{LIFECYCLE_TARGET, RESOURCES_TARGET, Telemetry};
use scripted_port::{Answer, ScriptedPort, run};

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

/// Asserts that a line was written at `level` that starts with `start` and
/// holds each of `held`, and forgets the lines so far.
fn told(level: Level, start: &str, held: &[&str]) {
    let lines = std::mem::take(&mut *LINES.0.lock().unwrap());
    let matches = |(at, line): &(Level, String)| {
        *at == level && line.starts_with(start) && held.iter().all(|part| line.contains(part))
    };
    assert!(lines.iter().any(matches), "{start}: {lines:#?}");
}

fn failure(code: &str) -> Answer {
    Answer::Failure(PortError::Database(DatabaseError::classify(
        &Dialect::POSTGRES,
        NativeFailure {
            code: Some(code),
            message: "the server's words",
            constraint: None,
            schema: None,
            table: None,
        },
    )))
}

#[test]
fn a_logger_is_told_of_streams_failed_rollbacks_and_resources() {
    log::set_logger(&LINES).unwrap();
    log::set_max_level(LevelFilter::Info);
    let telemetry = || Telemetry::builder().failure_text(true).build();

    let port = ScriptedPort::answering([page_of(&[1])]);
    let streaming = runtime(&port, vec![Box::new(telemetry())]);
    run(stream_orders(&streaming, 1)).unwrap();
    let opened = [
        "parallax.target=sales.Order",
        "parallax.purpose=\"wire\"",
        "parallax.batch_size=1",
        "parallax.edition=\"scripted\"",
    ];
    told(Level::Info, "parallax.stream; ", &opened);

    let port = ScriptedPort::answering([
        Answer::Proceed,
        Answer::Proceed,
        failure("40P01"),
        failure("08006"),
    ]);
    let writing = runtime(&port, vec![Box::new(telemetry())]);
    let options = TxnOptions::default();
    let attempts = transact(&writing, AccessMode::ReadWrite, &options, async |attempt| {
        amend(&writing, attempt, 1, "owner").await
    });
    run(attempts).unwrap_err();
    let rollback = [
        "parallax.rollback_error_type=\"parallax::Error\"",
        "parallax.rollback_error_code=\"database-statement-failed\"",
        "parallax.rollback_message=",
        "parallax.rollback_stacktrace=",
    ];
    told(
        Level::Error,
        "transaction attempt rollback-failed",
        &rollback,
    );

    let suspect = ReleaseOutcome::invalidated(CleanupCode::Suspect.into());
    let port = ScriptedPort::answering([answering([&[&[1]]])]).releasing([Some(suspect)]);
    let reading = runtime(&port, vec![Box::new(telemetry())]);
    run(read_orders(&reading)).unwrap();
    let cleanup = [
        "parallax.execution_id=",
        "parallax.activity_id=",
        "parallax.cleanup_code=\"suspect\"",
    ];
    told(Level::Warn, "a database operation could not", &cleanup);

    let report = ResourceReport::Readiness {
        route: Route::Reader,
        readiness: RouteReadiness::Refused,
    };
    telemetry().report_resource(&report);
    let readiness = [
        "parallax.route=\"reader\"",
        "parallax.readiness=\"refused\"",
    ];
    told(Level::Warn, &report.to_string(), &readiness);
}
