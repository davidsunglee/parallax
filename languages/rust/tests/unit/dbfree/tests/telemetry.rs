//! What `Telemetry` makes of an operation's events, over a scripted port: its
//! spans, its log records and its metrics.

mod observed_reads;
mod scripted_port;

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Waker};

use allocation_counter::measure;
use observed_reads::{
    amend, answering, orders, page_of, read, read_orders, runtime, stream_orders, transact,
};
use parallax_core::{
    AccessMode, AcquisitionError, AcquisitionReason, BoxError, CleanupCode, CleanupOccasion,
    DatabaseError, Dialect, Error, ExecutionEvent, LifecycleHandler, LifecycleProvider,
    NativeFailure, OrderedWriteResult, PoolMeasurements, PoolMetricsSource, PoolPurpose,
    PoolSample, PortError, ReadPolicy, ReadPurpose, ReleaseOutcome, ResourceReport, RetryPolicy,
    RootExecution, Route, RouteReadiness, Runtime, StandaloneRead, StatementOutcome, TxnOptions,
};
use parallax_telemetry::{LIFECYCLE_TARGET, RESOURCES_TARGET, Telemetry};
use parallax_telemetry_capture::{CapturedRecord, CapturedSpan, MetricsCapture, TraceCapture};
use scripted_port::{Answer, ScriptedPort, run};
use tracing::{Level, info_span};

type Observed = Arc<Runtime<()>>;

/// What `operation` traces over `port`, run in a span of its caller's.
fn traced(
    telemetry: Telemetry,
    port: &ScriptedPort,
    operation: impl AsyncFnOnce(&Observed),
) -> TraceCapture {
    let capture = TraceCapture::default();
    let _installed = capture.install();
    traced_here(telemetry, port, operation);
    capture
}

fn traced_here(telemetry: Telemetry, port: &ScriptedPort, operation: impl AsyncFnOnce(&Observed)) {
    let runtime = runtime(port, vec![Box::new(telemetry)]);
    info_span!("caller").in_scope(|| run(operation(&runtime)));
}

/// Each span under its parent, and what its activity came to.
fn outline(capture: &TraceCapture) -> Vec<String> {
    let spans = capture.spans();
    let depth = |span: &CapturedSpan| {
        let parent = |span: &CapturedSpan| span.parent.map(|parent| spans[parent].clone());
        std::iter::successors(parent(span), parent).count()
    };
    let line = |span: &CapturedSpan| {
        assert!(span.closed, "{span:?}");
        let outcome = field(&span.fields, "parallax.outcome").unwrap_or("");
        let name = format!("{}{} {outcome}", "  ".repeat(depth(span)), span.name);
        name.trim_end().to_owned()
    };
    spans.iter().map(line).collect()
}

fn field<'f>(fields: &'f BTreeMap<&'static str, String>, name: &str) -> Option<&'f str> {
    fields.get(name).map(String::as_str)
}

/// The fields of `held` that `names` names, where it has them.
fn fields<'f, const N: usize>(
    held: &'f BTreeMap<&'static str, String>,
    names: [&str; N],
) -> [Option<&'f str>; N] {
    names.map(|name| field(held, name))
}

fn spans(capture: &TraceCapture, name: &str) -> Vec<CapturedSpan> {
    let mut spans = capture.spans();
    spans.retain(|span| span.name == name);
    spans
}

fn span(capture: &TraceCapture, name: &str) -> CapturedSpan {
    let spans = spans(capture, name);
    assert_eq!(spans.len(), 1, "{spans:?}");
    spans[0].clone()
}

/// Each record's level, the name of the span it stands under, and its message.
fn written(capture: &TraceCapture) -> Vec<(Level, &'static str, String)> {
    let spans = capture.spans();
    let summary = |record: CapturedRecord| {
        let span = record.span.map_or("none", |span| spans[span].name);
        (record.level, span, record.message)
    };
    capture.records().into_iter().map(summary).collect()
}

/// Every value any span or record holds.
fn everything(capture: &TraceCapture) -> String {
    let spans = capture.spans().into_iter().map(|span| span.fields);
    let records = capture.records().into_iter();
    let records = records.map(|record| (record.fields, record.message));
    format!(
        "{:?}{:?}",
        spans.collect::<Vec<_>>(),
        records.collect::<Vec<_>>()
    )
}

fn retrying(retries: u32) -> TxnOptions {
    TxnOptions::default().with_retry_policy(RetryPolicy::new(retries))
}

/// Writes accounts one to `count` in one invocation, none like the one before
/// it, in a transaction retried at most `retries` times.
async fn writing(runtime: &Observed, count: i64, retries: u32) -> Result<(), Error> {
    let options = retrying(retries);
    transact(runtime, AccessMode::ReadWrite, &options, async |attempt| {
        for id in 1..=count {
            let field = if id % 2 == 0 { "owner" } else { "note" };
            amend(runtime, attempt, id, field).await?;
        }
        Ok(())
    })
    .await
}

fn database_failure(code: &str) -> PortError {
    PortError::Database(DatabaseError::classify(
        &Dialect::POSTGRES,
        NativeFailure {
            code: Some(code),
            message: "Key (id)=(secret) already exists",
            constraint: None,
            schema: None,
            table: None,
        },
    ))
}

fn deadlock() -> Answer {
    Answer::Failure(database_failure("40P01"))
}

fn all_affected(count: usize) -> Answer {
    let outcomes = vec![StatementOutcome::Affected(1); count];
    Answer::OrderedWrites(OrderedWriteResult::Complete(outcomes))
}

fn unavailable() -> PortError {
    PortError::Acquisition(AcquisitionError::new(AcquisitionReason::Unavailable, None))
}

fn suspect() -> ReleaseOutcome {
    ReleaseOutcome::invalidated(CleanupCode::Suspect.into())
}

const SUSPECT: ResourceReport = ResourceReport::Cleanup {
    occasion: CleanupOccasion::Operation,
    code: CleanupCode::Suspect,
};

/// Polls `future` once and drops it unfinished.
fn dropped<F: Future>(future: F) {
    let mut context = Context::from_waker(Waker::noop());
    assert!(pin!(future).poll(&mut context).is_pending());
}

#[test]
fn each_activity_has_a_span_under_the_one_it_runs_in() {
    let port = ScriptedPort::answering([
        Answer::Proceed,
        Answer::Proceed,
        all_affected(2),
        answering([&[&[1]]]),
        answering([&[&[1, 1], &[2, 1]], &[]]),
    ]);
    let capture = traced(Telemetry::new(), &port, async |runtime| {
        transact(
            runtime,
            AccessMode::ReadWrite,
            &retrying(2),
            async |attempt| {
                amend(runtime, attempt, 1, "owner").await?;
                amend(runtime, attempt, 2, "note").await?;
                let plan = orders(runtime, &["items", "notes"]);
                attempt
                    .read(runtime, &plan, ReadPurpose::Typed, |_, _| Ok(()))
                    .await
            },
        )
        .await
        .unwrap();
    });
    assert_eq!(
        outline(&capture),
        [
            "caller",
            "  parallax.transaction_invocation committed",
            "    parallax.transaction_attempt committed",
            "      parallax.acquisition acquired",
            "      parallax.flush completed",
            "        parallax.database_call completed",
            "        parallax.database_call completed",
            "      parallax.read completed",
            "        parallax.database_call completed",
            "        parallax.database_call completed",
            "        parallax.database_call completed",
            "      parallax.release returned",
        ]
    );
    let spans = &capture.spans()[1..];
    assert!(spans.iter().all(|span| span.target == LIFECYCLE_TARGET));
    let execution = |span: &CapturedSpan| span.fields["parallax.execution_id"].clone();
    assert!(
        spans
            .iter()
            .all(|span| execution(span) == execution(&spans[0]))
    );
}

#[test]
fn each_span_holds_what_its_activity_states() {
    let port = ScriptedPort::answering([
        Answer::Proceed,
        Answer::Proceed,
        all_affected(2),
        Answer::Proceed,
    ]);
    let capture = traced(Telemetry::new(), &port, async |runtime| {
        writing(runtime, 2, 2).await.unwrap();
    });
    let invocation = span(&capture, "parallax.transaction_invocation");
    assert_eq!(
        fields(
            &invocation.fields,
            [
                "parallax.activity_id",
                "parallax.access_mode",
                "parallax.isolation",
                "parallax.concurrency",
                "parallax.max_retries",
                "otel.status_code",
            ]
        ),
        [
            Some("1"),
            Some("read-write"),
            Some("read-committed"),
            Some("optimistic"),
            Some("2"),
            None
        ]
    );
    let attempt = span(&capture, "parallax.transaction_attempt");
    assert_eq!(attempt.fields["parallax.edition"], "scripted");
    let acquisition = span(&capture, "parallax.acquisition");
    assert_eq!(
        fields(
            &acquisition.fields,
            [
                "parallax.read_policy",
                "parallax.route",
                "parallax.fallback"
            ]
        ),
        [Some("writer-only"), Some("writer"), None]
    );
    assert!(acquisition.fields.contains_key("parallax.duration_ns"));
    let flush = span(&capture, "parallax.flush");
    assert_eq!(flush.fields["parallax.trigger"], "pre-commit");
    let release = span(&capture, "parallax.release");
    assert!(release.fields.contains_key("parallax.hold_duration_ns"));

    let [first, second] = &spans(&capture, "parallax.database_call")[..] else {
        panic!("two accounts take two calls");
    };
    for call in [first, second] {
        let facts = [
            "otel.kind",
            "parallax.kind",
            "parallax.affected_rows",
            "parallax.returned_rows",
            "parallax.shared_timing_id",
        ];
        assert_eq!(
            fields(&call.fields, facts),
            [
                Some("client"),
                Some("write"),
                Some("1"),
                None,
                field(&first.fields, "parallax.activity_id"),
            ]
        );
    }
    assert_eq!(
        first.fields["parallax.duration_ns"],
        second.fields["parallax.duration_ns"]
    );
    let sql = &first.fields["db.query.text"];
    assert!(
        sql.starts_with("update") && sql.contains("version = ?"),
        "{sql}"
    );
}

#[test]
fn a_stream_s_span_holds_each_page_s() {
    let port = ScriptedPort::answering([page_of(&[1, 2]), page_of(&[2])]);
    let capture = traced(Telemetry::new(), &port, async |runtime| {
        stream_orders(runtime, 1).await.unwrap();
    });
    assert_eq!(
        outline(&capture),
        [
            "caller",
            "  parallax.stream exhausted",
            "    parallax.stream_batch completed",
            "      parallax.acquisition acquired",
            "      parallax.database_call completed",
            "      parallax.release returned",
            "    parallax.stream_batch completed",
            "      parallax.acquisition acquired",
            "      parallax.database_call completed",
            "      parallax.release returned",
        ]
    );
    let stream = span(&capture, "parallax.stream");
    assert_eq!(
        fields(
            &stream.fields,
            [
                "parallax.target",
                "parallax.purpose",
                "parallax.batch_size",
                "parallax.edition"
            ]
        ),
        [
            Some("sales.Order"),
            Some("wire"),
            Some("1"),
            Some("scripted")
        ]
    );
}

#[test]
fn the_span_a_subscriber_refuses_leaves_its_children_to_its_own_parent() {
    let port = ScriptedPort::answering([answering([&[&[1]]])]);
    let capture = TraceCapture::default();
    let _installed = capture.install_refusing("parallax.read");
    traced_here(Telemetry::new(), &port, async |runtime| {
        read_orders(runtime).await.unwrap();
    });
    assert_eq!(
        outline(&capture),
        [
            "caller",
            "  parallax.acquisition acquired",
            "  parallax.database_call completed",
            "  parallax.release returned",
        ]
    );
    let summary = (Level::INFO, "caller", "read completed".to_owned());
    assert_eq!(written(&capture), [summary]);
}

#[test]
fn a_success_is_one_record_that_sums_the_root() {
    let port = ScriptedPort::answering([Answer::Proceed, Answer::Proceed, all_affected(3)]);
    let capture = traced(Telemetry::new(), &port, async |runtime| {
        writing(runtime, 3, 0).await.unwrap();
    });
    let records = capture.records();
    let invocation = "parallax.transaction_invocation";
    let message = "transaction committed".to_owned();
    assert_eq!(written(&capture), [(Level::INFO, invocation, message)]);
    assert_eq!(records[0].target, LIFECYCLE_TARGET);
    let totals = [
        "parallax.attempts",
        "parallax.reads",
        "parallax.flushes",
        "parallax.stream_batches",
        "parallax.database_calls",
        "parallax.returned_rows",
        "parallax.affected_rows",
    ];
    assert_eq!(
        fields(&records[0].fields, totals),
        ["1", "0", "1", "0", "3", "0", "3"].map(Some)
    );
    let calls = spans(&capture, "parallax.database_call");
    assert_eq!(
        records[0].fields["parallax.database_duration_ns"], calls[0].fields["parallax.duration_ns"],
        "the one invocation's duration is counted once"
    );
}

const FAILURE: [&str; 5] = [
    "error.type",
    "parallax.error_code",
    "db.response.status_code",
    "parallax.database_category",
    "parallax.cause_activity_id",
];

#[test]
fn a_failure_is_told_by_its_type_and_codes_and_by_no_text() {
    let port = ScriptedPort::answering([Answer::Proceed, deadlock()]);
    let capture = traced(Telemetry::new(), &port, async |runtime| {
        read_orders(runtime).await.unwrap_err();
    });
    let code = Some("database-statement-failed");
    let of_call = [
        Some("parallax::Error"),
        code,
        Some("40P01"),
        Some("deadlock"),
        None,
    ];
    let of_read = [Some("parallax::Error"), code, None, None, Some("3")];
    let [call, read] =
        ["parallax.database_call", "parallax.read"].map(|name| span(&capture, name).fields);
    assert_eq!(fields(&call, FAILURE), of_call);
    assert_eq!(fields(&read, FAILURE), of_read);
    for failed in [&call, &read] {
        assert_eq!(failed["parallax.outcome"], "failed");
        assert_eq!(failed["otel.status_code"], "ERROR");
    }
    assert_eq!(
        written(&capture),
        [
            (
                Level::DEBUG,
                "parallax.database_call",
                "database call failed".to_owned()
            ),
            (Level::ERROR, "parallax.read", "read failed".to_owned()),
        ]
    );
    let records = capture.records();
    assert_eq!(fields(&records[0].fields, FAILURE), of_call);
    assert_eq!(records[0].fields["parallax.parent_activity_id"], "1");
    assert_eq!(fields(&records[1].fields, FAILURE), of_read);
    let everything = everything(&capture);
    assert!(!everything.contains("secret"), "{everything}");
    assert!(!everything.contains("exception"), "{everything}");
}

#[test]
fn a_call_that_did_not_run_has_not_failed_and_one_in_doubt_has() {
    let interrupted = OrderedWriteResult::Interrupted {
        confirmed: vec![StatementOutcome::Affected(1)],
        unconfirmed_count: 1,
        unsent_count: 1,
        error: database_failure("08006"),
    };
    let port = ScriptedPort::answering([
        Answer::Proceed,
        Answer::Proceed,
        Answer::OrderedWrites(interrupted),
    ]);
    let capture = traced(Telemetry::new(), &port, async |runtime| {
        writing(runtime, 3, 0).await.unwrap_err();
    });
    let calls = spans(&capture, "parallax.database_call");
    let told = |span: &CapturedSpan| {
        let names = [
            "parallax.outcome",
            "otel.status_code",
            "db.response.status_code",
        ];
        fields(&span.fields, names).map(|value| value.unwrap_or("").to_owned())
    };
    assert_eq!(
        calls.iter().map(told).collect::<Vec<_>>(),
        [
            ["completed", "", ""],
            ["unconfirmed", "ERROR", "08006"],
            ["not-executed", "", ""],
        ]
    );
    let messages: Vec<String> = written(&capture).into_iter().map(|told| told.2).collect();
    assert_eq!(messages[0], "database call unconfirmed");
    assert_eq!(messages[1], "flush failed");
}

#[test]
fn the_text_of_a_failure_is_shown_on_request() {
    let telemetry = Telemetry::builder().failure_text(true).build();
    let port = ScriptedPort::answering([Answer::Proceed, deadlock()]);
    let capture = traced(telemetry, &port, async |runtime| {
        read_orders(runtime).await.unwrap_err();
    });
    let names = ["parallax.database_call", "parallax.read"];
    let spans = names.map(|name| span(&capture, name).fields);
    let records = capture.records().into_iter().map(|record| record.fields);
    for failed in spans.into_iter().chain(records) {
        assert_ne!(failed["exception.message"], "");
        assert!(
            failed["exception.stacktrace"].contains("secret"),
            "{failed:?}"
        );
    }
}

#[test]
fn a_retry_hides_a_failure_its_record_warns_of() {
    let telemetry = Telemetry::builder().spans(false).build();
    let port = ScriptedPort::answering([
        Answer::Proceed,
        Answer::Proceed,
        deadlock(),
        Answer::Proceed,
        Answer::Proceed,
        Answer::Proceed,
        Answer::Count(1),
    ]);
    let capture = traced(telemetry, &port, async |runtime| {
        writing(runtime, 1, 1).await.unwrap();
    });
    assert_eq!(outline(&capture), ["caller"]);
    let record = |level, message: &str| (level, "caller", message.to_owned());
    assert_eq!(
        written(&capture),
        [
            record(Level::DEBUG, "database call failed"),
            record(Level::DEBUG, "flush failed"),
            record(Level::WARN, "transaction attempt rolled-back"),
            record(Level::INFO, "transaction committed"),
        ]
    );
    let records = capture.records();
    assert_eq!(
        fields(
            &records[2].fields,
            ["parallax.phase", "parallax.retry_eligible"]
        ),
        [Some("pre-commit"), Some("true")]
    );
    assert_eq!(records[3].fields["parallax.attempts"], "2");
}

#[test]
fn a_failed_rollback_is_an_error_told_beside_what_it_followed() {
    for shown in [false, true] {
        let telemetry = Telemetry::builder().failure_text(shown).build();
        let port = ScriptedPort::answering([
            Answer::Proceed,
            Answer::Proceed,
            deadlock(),
            Answer::Failure(database_failure("08006")),
        ]);
        let capture = traced(telemetry, &port, async |runtime| {
            writing(runtime, 1, 3).await.unwrap_err();
        });
        let attempt = span(&capture, "parallax.transaction_attempt");
        let records = capture.records();
        assert_eq!(records[2].level, Level::ERROR);
        assert_eq!(records[2].message, "transaction attempt rollback-failed");
        for told in [&attempt.fields, &records[2].fields] {
            assert_eq!(
                fields(
                    told,
                    [
                        "parallax.phase",
                        "parallax.retry_eligible",
                        "parallax.rollback_error_type",
                        "parallax.rollback_error_code",
                    ]
                ),
                [
                    Some("pre-commit"),
                    Some("true"),
                    Some("parallax::Error"),
                    Some("database-statement-failed"),
                ]
            );
            let texts = ["parallax.rollback_message", "parallax.rollback_stacktrace"];
            assert_eq!(
                fields(told, texts).map(|text| text.is_some()),
                [shown; 2],
                "{told:?}"
            );
        }
    }
}

#[test]
fn a_connection_the_writer_gave_in_the_reader_s_place_says_why() {
    let port = ScriptedPort::answering([
        Answer::Failure(unavailable()),
        Answer::Proceed,
        answering([&[&[1]]]),
    ])
    .with_reader_at(&[]);
    let capture = traced(Telemetry::new(), &port, async |runtime| {
        let authority = runtime.database_login_authority();
        StandaloneRead::begin(runtime, &authority, ReadPolicy::ReaderPreferred)
            .unwrap()
            .read(&orders(runtime, &[]), ReadPurpose::Typed, |_, _| Ok(()))
            .await
            .unwrap();
    });
    let acquisition = span(&capture, "parallax.acquisition");
    assert_eq!(
        fields(
            &acquisition.fields,
            [
                "parallax.read_policy",
                "parallax.route",
                "parallax.fallback"
            ]
        ),
        [
            Some("reader-preferred"),
            Some("writer"),
            Some("unavailable")
        ]
    );
}

#[test]
fn a_transaction_that_cannot_begin_fails_with_its_acquisition() {
    let port = ScriptedPort::answering([Answer::Failure(unavailable())]);
    let capture = traced(Telemetry::new(), &port, async |runtime| {
        writing(runtime, 1, 1).await.unwrap_err();
    });
    assert_eq!(
        outline(&capture),
        [
            "caller",
            "  parallax.transaction_invocation failed",
            "    parallax.transaction_attempt begin-failed",
            "      parallax.acquisition failed",
        ]
    );
    let acquisition = span(&capture, "parallax.acquisition");
    assert_eq!(
        fields(
            &acquisition.fields,
            ["parallax.acquisition_reason", "parallax.route"]
        ),
        [Some("unavailable"), Some("writer")]
    );
    assert_eq!(written(&capture)[0].2, "acquisition failed");
}

#[test]
fn failed_pages_and_streams_and_a_stream_let_go_of_say_so() {
    let port = ScriptedPort::answering([Answer::Proceed, deadlock()]);
    let capture = traced(Telemetry::new(), &port, async |runtime| {
        stream_orders(runtime, 1).await.unwrap_err();
    });
    let messages: Vec<String> = written(&capture).into_iter().map(|told| told.2).collect();
    assert_eq!(
        messages,
        [
            "database call failed",
            "stream batch failed",
            "stream failed"
        ]
    );
    let port = ScriptedPort::answering([Answer::Proceed, Answer::Never]);
    let capture = traced(Telemetry::new(), &port, async |runtime| {
        dropped(stream_orders(runtime, 1));
    });
    let stream = span(&capture, "parallax.stream");
    assert_eq!(stream.fields["parallax.outcome"], "closed-early");
}

#[test]
fn a_problem_in_releasing_a_connection_is_a_warning_of_its_own_target() {
    let kept = ScriptedPort::answering([answering([&[&[1]]])]).releasing([Some(suspect())]);
    let refused = ScriptedPort::answering([Answer::Unacquired(unavailable(), suspect())]);
    for (port, name) in [
        (kept, "parallax.release"),
        (refused, "parallax.acquisition"),
    ] {
        let capture = traced(Telemetry::new(), &port, async |runtime| {
            let _ = read_orders(runtime).await;
        });
        let records = capture.records();
        let resources: Vec<_> = records
            .iter()
            .filter(|record| record.target == RESOURCES_TARGET)
            .collect();
        let [record] = resources[..] else {
            panic!("one release met one problem: {records:?}");
        };
        assert_eq!(record.level, Level::WARN);
        assert_eq!(record.message, SUSPECT.to_string());
        assert_eq!(record.fields["parallax.cleanup_code"], "suspect");
        let under = record.span.map(|span| capture.spans()[span].name);
        assert_eq!(under, Some(name));
    }
}

#[test]
fn a_release_no_longer_awaited_is_no_problem_until_it_meets_one() {
    let port = ScriptedPort::answering([answering([&[&[1]]])]).releasing([None]);
    let capture = traced(Telemetry::new(), &port, async |runtime| {
        dropped(read_orders(runtime));
        port.settle(suspect());
    });
    assert_eq!(
        span(&capture, "parallax.release").fields["parallax.outcome"],
        "release-unconfirmed"
    );
    let records = capture.records();
    let told: Vec<_> = records
        .iter()
        .filter(|record| record.target == RESOURCES_TARGET)
        .map(|record| (record.span, record.message.clone()))
        .collect();
    assert_eq!(told, [(None, SUSPECT.to_string())]);
}

#[test]
fn a_reader_s_readiness_is_told_at_the_level_it_deserves() {
    let capture = TraceCapture::default();
    let _installed = capture.install();
    let telemetry = Telemetry::default();
    let quiet = Telemetry::builder().logs(false).build();
    let states = [
        (RouteReadiness::Pending, Level::WARN),
        (RouteReadiness::Verified, Level::INFO),
        (RouteReadiness::Refused, Level::WARN),
    ];
    for (readiness, level) in states {
        let route = Route::Reader;
        let report = ResourceReport::Readiness { route, readiness };
        telemetry.report_resource(&report);
        quiet.report_resource(&report);
        let record = capture.records().pop().unwrap();
        assert_eq!((record.level, record.target), (level, RESOURCES_TARGET));
        assert_eq!(record.message, report.to_string());
        assert_eq!(
            fields(&record.fields, ["parallax.route", "parallax.readiness"]),
            [Some("reader"), Some(readiness.name())]
        );
    }
    assert_eq!(capture.records().len(), 3);
}

#[test]
fn each_signal_is_switched_off_alone() {
    let recorded = |telemetry: Telemetry| {
        let metrics = MetricsCapture::default();
        let _recorder = metrics.install();
        let port = ScriptedPort::answering([answering([&[&[1]]])]);
        let capture = traced(telemetry, &port, async |runtime| {
            read_orders(runtime).await.unwrap();
        });
        [
            capture.spans().len() > 1,
            !capture.records().is_empty(),
            !metrics.names().is_empty(),
        ]
    };
    let builder = Telemetry::builder;
    assert_eq!(recorded(builder().build()), [true, true, true]);
    assert_eq!(
        recorded(builder().spans(false).build()),
        [false, true, true]
    );
    assert_eq!(recorded(builder().logs(false).build()), [true, false, true]);
    assert_eq!(
        recorded(builder().metrics(false).build()),
        [true, true, false]
    );
    let untraced = || builder().spans(false).logs(false);
    assert_eq!(recorded(untraced().build()), [false, false, true]);
    let silent = untraced().metrics(false);
    assert_eq!(recorded(silent.build()), [false, false, false]);
}

#[test]
fn the_text_of_a_statement_is_left_out_on_request() {
    let telemetry = Telemetry::builder().statement_text(false).build();
    let port = ScriptedPort::answering([answering([&[&[1]]])]);
    let capture = traced(telemetry, &port, async |runtime| {
        read_orders(runtime).await.unwrap();
    });
    let call = span(&capture, "parallax.database_call");
    assert_eq!(field(&call.fields, "db.query.text"), None);
    let everything = everything(&capture);
    assert!(!everything.contains("select"), "{everything}");
}

/// A provider that adds up the bytes `Telemetry` holds on to as it handles
/// each event of a Database Call.
struct Weighing {
    telemetry: Telemetry,
    retained: Arc<Mutex<i64>>,
}

impl LifecycleProvider for Weighing {
    fn open(&self, root: &RootExecution) -> Result<Option<Box<dyn LifecycleHandler>>, BoxError> {
        let mut handler = self.telemetry.open(root)?.unwrap();
        let retained = Arc::clone(&self.retained);
        Ok(Some(Box::new(move |event: &ExecutionEvent<'_>| {
            let mut returned = Ok(());
            let weight = measure(|| returned = handler.handle(event));
            if matches!(
                event,
                ExecutionEvent::DatabaseCallStarted(_) | ExecutionEvent::DatabaseCallFinished(_)
            ) {
                *retained.lock().unwrap() += weight.bytes_current;
            }
            returned
        })))
    }
}

#[test]
fn a_wide_invocation_holds_no_more_than_a_narrow_one() {
    for width in [2, 64] {
        let port = ScriptedPort::answering([
            Answer::Proceed,
            Answer::Proceed,
            all_affected(usize::try_from(width).unwrap()),
        ]);
        let capture = traced(Telemetry::new(), &port, async |runtime| {
            writing(runtime, width, 0).await.unwrap();
        });
        let calls = spans(&capture, "parallax.database_call");
        assert_eq!(i64::try_from(calls.len()).unwrap(), width);
        assert_eq!(
            capture.most_open(),
            5,
            "the caller, the invocation, its attempt, its flush and one call"
        );
    }

    let retained = Arc::new(Mutex::new(0));
    let weighing = Weighing {
        telemetry: Telemetry::new(),
        retained: Arc::clone(&retained),
    };
    let port = ScriptedPort::answering([Answer::Proceed, Answer::Proceed, all_affected(64)]);
    let runtime = runtime(&port, vec![Box::new(weighing)]);
    run(writing(&runtime, 64, 0)).unwrap();
    assert_eq!(*retained.lock().unwrap(), 0);
}

/// A pool whose idle connections are as many as it has been sampled times.
struct CountingPool {
    route: Route,
    purpose: PoolPurpose,
    samples: Mutex<usize>,
}

impl PoolMetricsSource for CountingPool {
    fn route(&self) -> Route {
        self.route
    }

    fn purpose(&self) -> PoolPurpose {
        self.purpose
    }

    fn sample(&self) -> PoolSample {
        let mut samples = self.samples.lock().unwrap();
        *samples += 1;
        PoolSample::Available {
            measurements: PoolMeasurements {
                min_size: 1,
                max_size: 8,
                managed: 4,
                idle: *samples,
                waiting: 2,
            },
            readiness: RouteReadiness::Verified,
        }
    }
}

/// A pool that cannot be read.
struct UnreadablePool;

impl PoolMetricsSource for UnreadablePool {
    fn route(&self) -> Route {
        Route::Writer
    }

    fn purpose(&self) -> PoolPurpose {
        PoolPurpose::Application
    }

    fn sample(&self) -> PoolSample {
        PoolSample::Detached
    }
}

/// The metrics of `operation` over `port`, whose telemetry observes a pool of
/// each route and purpose, less the one `let_go`.
fn measured(
    port: &ScriptedPort,
    let_go: Option<usize>,
    operation: impl AsyncFnOnce(&Observed),
) -> MetricsCapture {
    let metrics = MetricsCapture::default();
    let recorder = metrics.install();
    let telemetry = Telemetry::new();
    let mut observations: Vec<_> = [
        (Route::Writer, PoolPurpose::Application),
        (Route::Reader, PoolPurpose::Application),
        (Route::Writer, PoolPurpose::Reservation),
    ]
    .map(|(route, purpose)| {
        let samples = Mutex::new(0);
        let pool = CountingPool {
            route,
            purpose,
            samples,
        };
        telemetry.observe_pool(Arc::new(pool)).unwrap().unwrap()
    })
    .into();
    let _unreadable = telemetry.observe_pool(Arc::new(UnreadablePool)).unwrap();
    if let Some(index) = let_go {
        observations.remove(index);
    }
    let runtime = runtime(port, vec![Box::new(telemetry)]);
    run(operation(&runtime));
    drop(recorder);
    metrics
}

fn idle(metrics: &MetricsCapture) -> [Vec<f64>; 3] {
    [
        "{route=writer,purpose=application}",
        "{route=reader,purpose=application}",
        "{route=writer,purpose=reservation}",
    ]
    .map(|pool| metrics.values(&format!("parallax.connection_pool.idle{pool}")))
}

#[test]
fn a_connection_s_events_refresh_the_gauges_of_the_pool_it_came_from() {
    let port = ScriptedPort::answering([answering([&[&[1]]])]);
    let metrics = measured(&port, None, async |runtime| {
        read_orders(runtime).await.unwrap();
    });
    assert_eq!(idle(&metrics), [vec![1.0, 2.0], vec![], vec![]]);
    let gauges = [
        ("parallax.connection_pool.min_size", 1.0),
        ("db.client.connection.max", 8.0),
        ("parallax.connection_pool.managed", 4.0),
        ("db.client.connection.pending_requests", 2.0),
    ];
    for (gauge, value) in gauges {
        let name = format!("{gauge}{{route=writer,purpose=application}}");
        assert_eq!(metrics.values(&name), [value; 2], "{name}");
    }

    let port = ScriptedPort::answering([answering([&[&[1]]])]);
    let let_go = measured(&port, Some(0), async |runtime| {
        read_orders(runtime).await.unwrap();
    });
    assert_eq!(idle(&let_go), [vec![], vec![], vec![]]);
}

#[test]
fn an_acquisition_that_names_no_route_refreshes_each_it_may_have_asked() {
    let port = ScriptedPort::answering([Answer::Never]);
    let metrics = measured(&port, None, async |runtime| {
        dropped(read_orders(runtime));
    });
    assert_eq!(idle(&metrics), [vec![1.0], vec![1.0], vec![]]);
    let waited = "db.client.connection.wait_time\
        {route=unknown,purpose=application,outcome=preparation-failed}";
    assert_eq!(metrics.values(waited).len(), 1);
}

#[test]
fn an_invocation_is_timed_once_whatever_the_calls_it_carries() {
    let port = ScriptedPort::answering([Answer::Proceed, Answer::Proceed, all_affected(3)]);
    let metrics = measured(&port, None, async |runtime| {
        writing(runtime, 3, 0).await.unwrap();
    });
    let calls = metrics.values("parallax.database_calls{kind=write,outcome=completed}");
    assert_eq!(calls, [1.0; 3]);
    let timed = metrics.values("db.client.operation.duration{kind=write}");
    assert_eq!(timed.len(), 1);

    let failing = ScriptedPort::answering([answering([&[&[1]]]), deadlock()]);
    let metrics = measured(&failing, None, async |runtime| {
        read(runtime, &["items", "notes"], || Ok(()))
            .await
            .unwrap_err();
    });
    let failed = metrics.values("parallax.database_calls{kind=read,outcome=failed}");
    assert_eq!(failed, [1.0; 2]);
    let timed = metrics.values("db.client.operation.duration{kind=read}");
    assert_eq!(
        timed.len(),
        2,
        "the orders alone, then what they hold together"
    );
}

#[test]
fn a_connection_is_measured_as_it_is_waited_for_and_held() {
    let port = ScriptedPort::answering([answering([&[&[1]]])]);
    let metrics = measured(&port, None, async |runtime| {
        read_orders(runtime).await.unwrap();
    });
    let waited = "db.client.connection.wait_time\
        {route=writer,purpose=application,outcome=acquired}";
    assert_eq!(metrics.values(waited).len(), 1);
    let held = "db.client.connection.use_time{route=writer,purpose=application}";
    assert_eq!(metrics.values(held).len(), 1);

    let units = metrics.units();
    let recorded = metrics.names();
    let recorded = recorded.iter().map(|name| name.split('{').next().unwrap());
    let recorded: std::collections::BTreeSet<_> = recorded.collect();
    let described: std::collections::BTreeSet<_> = units.keys().map(String::as_str).collect();
    assert_eq!(recorded, described);
}
