//! What `Telemetry` tells a `log` logger of what a scripted port alone meets, in
//! a process that has set no `tracing` subscriber.
#![cfg(feature = "log-bridge")]

mod observed_reads;
mod scripted_port;

use std::sync::Mutex;

use log::{Level, LevelFilter, Log, Metadata, Record};
use observed_reads::{amend, answering, read_orders, runtime, transact};
use parallax_core::{AccessMode, TransactionOptions};
use parallax_telemetry::{LIFECYCLE_TARGET, RESOURCES_TARGET, Telemetry};
use scripted_port::{Answer, ScriptedPort, run, sqlstate, suspect};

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

/// Asserts that a line was written at `level` that starts with `start` and
/// holds each of `held`, and that every line names its Database and execution, and
/// forgets the lines so far.
fn told(level: Level, start: &str, held: &[&str]) {
    let lines = std::mem::take(&mut *LINES.0.lock().unwrap());
    let named = |(_, line): &(Level, String)| {
        ["parallax.database=\"default\"", "parallax.execution_id="]
            .iter()
            .all(|field| line.contains(field))
    };
    assert!(lines.iter().all(named), "{lines:#?}");
    let matches = |(at, line): &(Level, String)| {
        *at == level && line.starts_with(start) && held.iter().all(|part| line.contains(part))
    };
    assert!(lines.iter().any(matches), "{start}: {lines:#?}");
}

#[test]
fn a_logger_is_told_of_a_failed_rollback_and_of_a_problem_in_a_release() {
    log::set_logger(&LINES).unwrap();
    log::set_max_level(LevelFilter::Trace);
    let telemetry = || Telemetry::builder().failure_text(true).build();

    let port = ScriptedPort::answering([
        Answer::Proceed,
        Answer::Proceed,
        sqlstate("40P01"),
        sqlstate("08006"),
    ]);
    let writing = runtime(&port, vec![Box::new(telemetry())]);
    let options = TransactionOptions::default();
    let attempts = transact(&writing, AccessMode::ReadWrite, &options, async |attempt| {
        amend(attempt, 1, "owner").await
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

    let port = ScriptedPort::answering([answering([&[&[1]]])]).releasing([Some(suspect())]);
    let reading = runtime(&port, vec![Box::new(telemetry())]);
    run(read_orders(&reading)).unwrap();
    let cleanup = [
        "parallax.execution_id=",
        "parallax.activity_id=",
        "parallax.cleanup_code=\"suspect\"",
    ];
    told(Level::Warn, "a database operation could not", &cleanup);
}
