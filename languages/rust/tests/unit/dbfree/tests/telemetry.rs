//! What `Telemetry` makes of an operation's events, over a scripted port: its
//! spans, its log records and its metrics.

mod observed_reads;
mod scripted_port;

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use allocation_counter::{AllocationInfo, measure};
use observed_reads::{
    amend, answering, orders, read, read_orders, runtime, stream_orders, transact,
};
use parallax_core::{
    AccessMode, AcquisitionError, AcquisitionReason, BoxError, Error, ExecutionEvent,
    LifecycleHandler, LifecycleProvider, OrderedWriteResult, PoolMeasurements, PoolMetricsSource,
    PoolPurpose, PoolSample, PortError, ReadPolicy, ReadPurpose, ResourceReport, RetryPolicy,
    RootExecution, Route, RouteReadiness, Runtime, StandaloneRead, StatementOutcome, TxnOptions,
};
use parallax_telemetry::{LIFECYCLE_TARGET, RESOURCES_TARGET, Telemetry};
use parallax_telemetry_capture::{CapturedSpan, MetricsCapture, TraceCapture, fields};
use scripted_port::{
    Answer, SUSPECT, ScriptedPort, database_failure, database_failure_saying, dropped_after, run,
    sqlstate, suspect,
};
use tracing::span::{Attributes, Id, Record};
use tracing::subscriber::set_default;
use tracing::{Event, Level, Metadata, Span, Subscriber, info_span};
use tracing_core::span::Current;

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

fn all_affected(count: usize) -> Answer {
    let outcomes = vec![StatementOutcome::Affected(1); count];
    Answer::OrderedWrites(OrderedWriteResult::Complete(outcomes))
}

/// A first statement that ran, a second that failed and a third that did not run
/// for it.
fn second_failed() -> Answer {
    Answer::OrderedWrites(OrderedWriteResult::Complete(vec![
        StatementOutcome::Affected(1),
        StatementOutcome::Failed(database_failure("40P01")),
        StatementOutcome::NotExecuted,
    ]))
}

/// A first statement that ran, then a lost connection that left `unconfirmed` in
/// doubt and `unsent` never sent.
fn interrupted(unconfirmed: usize, unsent: usize) -> Answer {
    Answer::OrderedWrites(OrderedWriteResult::Interrupted {
        confirmed: vec![StatementOutcome::Affected(1)],
        unconfirmed_count: unconfirmed,
        unsent_count: unsent,
        error: database_failure("08006"),
    })
}

fn unavailable() -> PortError {
    PortError::Acquisition(AcquisitionError::new(AcquisitionReason::Unavailable, None))
}

const INVOCATION: &str = "parallax.database_invocation";

const FAILURE: [&str; 5] = [
    "error.type",
    "parallax.error_code",
    "db.response.status_code",
    "parallax.database_category",
    "parallax.cause_activity_id",
];

#[test]
fn a_failure_is_told_by_its_type_and_codes_and_by_no_text() {
    let deadlock = database_failure_saying("40P01", "Key (id)=(secret) already exists");
    let port = ScriptedPort::answering([Answer::Proceed, Answer::Failure(deadlock)]);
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
    let [call, read] = [INVOCATION, "parallax.read"].map(|name| capture.span(name).fields);
    assert_eq!(fields(&call, FAILURE), of_call);
    assert_eq!(fields(&read, FAILURE), of_read);
    for failed in [&call, &read] {
        assert_eq!(failed["parallax.outcome"], "failed");
        assert_eq!(failed["otel.status_code"], "ERROR");
    }
    assert_eq!(
        capture.written(),
        [
            (Level::DEBUG, INVOCATION, "database call failed".to_owned()),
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
    let port = ScriptedPort::answering([Answer::Proceed, Answer::Proceed, interrupted(1, 1)]);
    let capture = traced(Telemetry::new(), &port, async |runtime| {
        writing(runtime, 3, 0).await.unwrap_err();
    });
    let invocation = capture.span(INVOCATION);
    let told = [
        "parallax.outcome",
        "otel.status_code",
        "db.response.status_code",
        "db.operation.batch.size",
        "parallax.affected_rows",
    ];
    assert_eq!(
        fields(&invocation.fields, told),
        ["unconfirmed", "ERROR", "08006", "3", "1"].map(Some)
    );
    let written = capture.written();
    let in_doubt = "database call unconfirmed".to_owned();
    assert_eq!(written[0], (Level::DEBUG, INVOCATION, in_doubt));
    let first: u64 = invocation.fields["parallax.activity_id"].parse().unwrap();
    let in_doubt = capture.records()[0].fields["parallax.activity_id"].clone();
    assert_eq!(in_doubt, (first + 1).to_string());
    assert_eq!(written[1].2, "flush failed");
}

#[test]
fn an_invocation_names_the_call_that_failed_only_where_the_failure_is_that_call_s_own() {
    let told = ["parallax.outcome", "parallax.failed_call", "error.type"];
    let error = Some("parallax::Error");
    for (count, answer, expected) in [
        (3, second_failed(), [Some("failed"), Some("2"), error]),
        (1, sqlstate("40P01"), [Some("failed"), None, error]),
        (3, interrupted(1, 1), [Some("unconfirmed"), None, error]),
        (3, interrupted(0, 2), [Some("not-executed"), None, None]),
    ] {
        let port = ScriptedPort::answering([Answer::Proceed, Answer::Proceed, answer]);
        let capture = traced(Telemetry::new(), &port, async |runtime| {
            writing(runtime, count, 0).await.unwrap_err();
        });
        assert_eq!(fields(&capture.span(INVOCATION).fields, told), expected);
    }

    let port = ScriptedPort::answering([answering([&[&[1]]]), sqlstate("40P01")]);
    let capture = traced(Telemetry::new(), &port, async |runtime| {
        let lists = ["items", "notes"];
        read(runtime, &lists, || Ok(())).await.unwrap_err();
    });
    let pipeline = capture.spans_named(INVOCATION).pop().unwrap().fields;
    assert_eq!(pipeline["db.operation.batch.size"], "2");
    assert_eq!(fields(&pipeline, told), [Some("failed"), None, error]);
}

#[test]
fn a_call_that_failed_is_logged_under_its_parent_where_its_invocation_s_span_is_refused() {
    let port = ScriptedPort::answering([Answer::Proceed, Answer::Proceed, second_failed()]);
    let capture = TraceCapture::default();
    let _installed = capture.install_refusing(INVOCATION);
    traced_here(Telemetry::new(), &port, async |runtime| {
        writing(runtime, 3, 0).await.unwrap_err();
    });
    assert!(capture.spans_named(INVOCATION).is_empty());
    let failed = "database call failed".to_owned();
    assert_eq!(
        capture.written()[0],
        (Level::DEBUG, "parallax.flush", failed)
    );
}

#[test]
fn an_activity_whose_span_is_refused_says_nothing_where_it_succeeds() {
    let port = ScriptedPort::answering([Answer::Proceed, Answer::Proceed, all_affected(3)]);
    let capture = TraceCapture::default();
    let _installed = capture.install_refusing("parallax.flush");
    traced_here(Telemetry::new(), &port, async |runtime| {
        writing(runtime, 3, 0).await.unwrap();
    });
    assert!(capture.spans_named("parallax.flush").is_empty());
    let invocation = capture.span(INVOCATION);
    assert_eq!(invocation.fields["parallax.outcome"], "completed");
    let summary = "transaction committed".to_owned();
    assert_eq!(
        capture.written(),
        [(Level::INFO, "parallax.transaction_invocation", summary)]
    );
}

/// The invocation that fetches both `lists` of one order, holding one row and two.
fn fetching(telemetry: Telemetry, lists: [&'static str; 2]) -> CapturedSpan {
    let port = ScriptedPort::answering([
        answering([&[&[1]]]),
        answering([&[&[1, 1, 1, 1]], &[&[2, 1, 1, 1], &[3, 1, 1, 1]]]),
    ]);
    let capture = traced(telemetry, &port, async |runtime| {
        read(runtime, &lists, || Ok(())).await.unwrap();
    });
    capture.spans_named(INVOCATION).pop().unwrap()
}

#[test]
fn an_invocation_of_several_statements_is_told_as_a_batch() {
    let told = [
        "otel.kind",
        "db.operation.batch.size",
        "parallax.call_kind",
        "parallax.target",
        "parallax.outcome",
        "parallax.returned_rows",
        "parallax.affected_rows",
        "parallax.failed_call",
    ];
    let lists = fetching(Telemetry::new(), ["items", "notes"]);
    assert_eq!(
        fields(&lists.fields, told),
        [
            Some("client"),
            Some("2"),
            Some("read"),
            Some("sales.Item"),
            Some("completed"),
            Some("3"),
            None,
            None
        ]
    );
    assert!(lists.fields.contains_key("parallax.duration_ns"));
    assert!(lists.fields["db.query.text"].contains("item"));
    let quiet = Telemetry::builder().statement_text(false).build();
    let quiet = fetching(quiet, ["items", "notes"]).fields;
    assert!(!quiet.contains_key("db.query.text"));

    let port = ScriptedPort::answering([answering([&[&[1]]])]);
    let capture = traced(Telemetry::new(), &port, async |runtime| {
        read_orders(runtime).await.unwrap();
    });
    let alone = capture.span(INVOCATION).fields;
    assert_eq!(
        fields(&alone, told)[1..4],
        [None, Some("read"), Some("sales.Order")]
    );
}

#[test]
fn each_run_of_statements_is_told_once_and_an_entity_only_where_all_share_it() {
    let port = ScriptedPort::answering([Answer::Proceed, Answer::Proceed, all_affected(3)]);
    let capture = traced(Telemetry::new(), &port, async |runtime| {
        writing(runtime, 3, 0).await.unwrap();
    });
    let alternating = capture.span(INVOCATION);
    assert_eq!(alternating.fields["parallax.target"], "sales.Account");
    let text = &alternating.fields["db.query.text"];
    let statements: Vec<&str> = text.split("; ").collect();
    let [first, second, third] = statements[..] else {
        panic!("three runs of one statement each: {text}");
    };
    assert_eq!(first, third);
    assert_ne!(first, second);

    let told = ["db.operation.batch.size", "parallax.target"];
    let of_two_entities = fetching(Telemetry::new(), ["items", "accounts"]);
    assert_eq!(fields(&of_two_entities.fields, told), [Some("2"), None]);
}

#[test]
fn a_retry_hides_a_failure_its_record_warns_of() {
    let telemetry = Telemetry::builder().spans(false).build();
    let port = ScriptedPort::answering([
        Answer::Proceed,
        Answer::Proceed,
        sqlstate("40P01"),
        Answer::Proceed,
        Answer::Proceed,
        Answer::Proceed,
        Answer::Count(1),
    ]);
    let capture = traced(telemetry, &port, async |runtime| {
        writing(runtime, 1, 1).await.unwrap();
    });
    assert_eq!(capture.outline(), ["caller"]);
    let record = |level, message: &str| (level, "caller", message.to_owned());
    assert_eq!(
        capture.written(),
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
            sqlstate("40P01"),
            sqlstate("08006"),
        ]);
        let capture = traced(telemetry, &port, async |runtime| {
            writing(runtime, 1, 3).await.unwrap_err();
        });
        let attempt = capture.span("parallax.transaction_attempt");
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
    let acquisition = capture.span("parallax.acquisition");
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
        capture.outline(),
        [
            "caller",
            "  parallax.transaction_invocation failed",
            "    parallax.transaction_attempt begin-failed",
            "      parallax.acquisition failed",
        ]
    );
    let acquisition = capture.span("parallax.acquisition");
    assert_eq!(
        fields(
            &acquisition.fields,
            ["parallax.acquisition_reason", "parallax.route"]
        ),
        [Some("unavailable"), Some("writer")]
    );
    assert_eq!(capture.written()[0].2, "acquisition failed");
}

#[test]
fn failed_pages_and_streams_and_a_stream_let_go_of_say_so() {
    let port = ScriptedPort::answering([Answer::Proceed, sqlstate("40P01")]);
    let capture = traced(Telemetry::new(), &port, async |runtime| {
        stream_orders(runtime, 1).await.unwrap_err();
    });
    let messages: Vec<String> = capture.written().into_iter().map(|told| told.2).collect();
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
        dropped_after(1, stream_orders(runtime, 1));
    });
    let stream = capture.span("parallax.stream");
    assert_eq!(stream.fields["parallax.outcome"], "closed-early");
}

#[test]
fn a_problem_in_releasing_a_connection_is_a_warning_of_its_own_target() {
    let kept = || ScriptedPort::answering([answering([&[&[1]]])]).releasing([Some(suspect())]);
    let refused = || ScriptedPort::answering([Answer::Unacquired(unavailable(), suspect())]);
    for (port, spans, name) in [
        (kept(), true, "parallax.release"),
        (refused(), true, "parallax.acquisition"),
        (kept(), false, "caller"),
        (refused(), false, "caller"),
    ] {
        let telemetry = Telemetry::builder().spans(spans).build();
        let capture = traced(telemetry, &port, async |runtime| {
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
        dropped_after(1, read_orders(runtime));
        port.settle(suspect());
    });
    assert_eq!(
        capture.span("parallax.release").fields["parallax.outcome"],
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
fn every_signal_names_its_database_which_is_default_until_named() {
    let named = || Telemetry::builder().database("orders").build();
    for (telemetry, name) in [(Telemetry::new(), "default"), (named(), "orders")] {
        let metrics = MetricsCapture::default();
        let _recorder = metrics.install();
        let port = ScriptedPort::answering([
            Answer::Proceed,
            Answer::Proceed,
            sqlstate("40P01"),
            Answer::Proceed,
        ])
        .releasing([Some(suspect())]);
        let capture = TraceCapture::default();
        let _installed = capture.install();
        telemetry.report_resource(&ResourceReport::Readiness {
            route: Route::Reader,
            readiness: RouteReadiness::Pending,
        });
        let runtime = runtime(&port, vec![Box::new(telemetry)]);
        run(writing(&runtime, 1, 0)).unwrap_err();

        let targets = capture.records().into_iter().map(|record| record.target);
        let targets: Vec<_> = targets.collect();
        assert_eq!(targets[0], RESOURCES_TARGET, "the reader's readiness");
        assert!(targets[1..].contains(&RESOURCES_TARGET), "{targets:?}");
        assert!(targets.contains(&LIFECYCLE_TARGET), "{targets:?}");
        let spans = capture.spans().into_iter().map(|span| span.fields);
        let records = capture.records().into_iter().map(|record| record.fields);
        for held in spans.chain(records) {
            assert_eq!(held["parallax.database"], name, "{held:?}");
        }
        let label = format!("{{parallax.database={name},");
        let recorded = metrics.names();
        assert_eq!(recorded.len(), 4, "{recorded:?}");
        for metric in recorded {
            assert!(metric.contains(&label), "{metric}");
        }
    }
}

/// A provider that shows `seen` each event once `Telemetry` has handled it, and
/// what handling it allocated.
struct Watched<F> {
    telemetry: Telemetry,
    seen: Arc<F>,
}

impl<F> LifecycleProvider for Watched<F>
where
    F: Fn(&ExecutionEvent<'_>, AllocationInfo) + Send + Sync + 'static,
{
    fn open(&self, root: &RootExecution) -> Result<Option<Box<dyn LifecycleHandler>>, BoxError> {
        let mut handler = self.telemetry.open(root)?.unwrap();
        let seen = Arc::clone(&self.seen);
        Ok(Some(Box::new(move |event: &ExecutionEvent<'_>| {
            let mut returned = Ok(());
            let allocated = measure(|| returned = handler.handle(event));
            seen(event, allocated);
            returned
        })))
    }
}

/// Writes `width` accounts in one invocation, showing `seen` each event of its
/// calls and the bytes that handling it left held.
fn writing_watched(
    telemetry: Telemetry,
    width: i64,
    seen: impl Fn(&ExecutionEvent<'_>, i64) + Send + Sync + 'static,
) {
    let port = ScriptedPort::answering([
        Answer::Proceed,
        Answer::Proceed,
        all_affected(usize::try_from(width).unwrap()),
    ]);
    let seen = Arc::new(
        move |event: &ExecutionEvent<'_>, allocated: AllocationInfo| {
            if matches!(
                event,
                ExecutionEvent::DatabaseCallStarted(_) | ExecutionEvent::DatabaseCallFinished(_)
            ) {
                seen(event, allocated.bytes_current);
            }
        },
    );
    let runtime = runtime(&port, vec![Box::new(Watched { telemetry, seen })]);
    run(writing(&runtime, width, 0)).unwrap();
}

#[test]
fn an_invocation_s_span_is_open_from_its_first_call_s_start_to_its_last_one_s_finish() {
    let capture = TraceCapture::default();
    let _installed = capture.install();
    let states = Arc::new(Mutex::new(Vec::new()));
    let (watching, noted) = (capture.clone(), Arc::clone(&states));
    writing_watched(Telemetry::new(), 3, move |event, _| {
        let started = matches!(event, ExecutionEvent::DatabaseCallStarted(_));
        let closed = watching.span(INVOCATION).closed;
        noted.lock().unwrap().push((started, closed));
    });
    let open = |started| (started, false);
    assert_eq!(
        *states.lock().unwrap(),
        [
            open(true),
            open(true),
            open(true),
            open(false),
            open(false),
            (false, true)
        ]
    );
}

#[test]
fn a_wide_invocation_holds_no_more_than_a_narrow_one() {
    for width in [2, 64] {
        let capture = TraceCapture::default();
        let _installed = capture.install();
        writing_watched(Telemetry::new(), width, |_, _| {});
        let invocation = capture.span(INVOCATION).fields;
        assert_eq!(invocation["db.operation.batch.size"], width.to_string());
        assert_eq!(
            capture.most_open(),
            4,
            "the transaction, its attempt, its flush and their invocation"
        );
    }

    let held = [2, 64].map(|width| {
        let asked = Arc::new(Asked::default());
        let _installed = set_default(Counting(Arc::clone(&asked)));
        let held = Arc::new(Mutex::new((0, 0)));
        let holding = Arc::clone(&held);
        let telemetry = Telemetry::builder().statement_text(false).build();
        writing_watched(telemetry, width, move |_, retained| {
            let mut held = holding.lock().unwrap();
            held.0 += retained;
            held.1 = held.1.max(held.0);
        });
        let (left, most) = *held.lock().unwrap();
        assert_eq!(left, 0, "{width}");
        assert_eq!(asked.invocations.load(Ordering::Relaxed), 1, "{width}");
        most
    });
    assert_eq!(held[0], held[1]);
}

/// A provider that notes whether `Telemetry` took each root.
struct Opened {
    telemetry: Telemetry,
    taken: Arc<Mutex<Vec<bool>>>,
}

impl LifecycleProvider for Opened {
    fn open(&self, root: &RootExecution) -> Result<Option<Box<dyn LifecycleHandler>>, BoxError> {
        let handler = self.telemetry.open(root)?;
        self.taken.lock().unwrap().push(handler.is_some());
        Ok(handler)
    }
}

#[test]
fn no_root_is_handled_where_every_signal_is_off_or_spans_have_no_subscriber() {
    let off = || Telemetry::builder().spans(false).logs(false).metrics(false);
    for (builder, subscribed, taken) in [
        (off(), true, false),
        (off().spans(true), true, true),
        (off().spans(true), false, false),
        (off().logs(true), false, true),
        (off().metrics(true), false, true),
    ] {
        let capture = TraceCapture::default();
        let _installed = subscribed.then(|| capture.install());
        let told = Arc::new(Mutex::new(Vec::new()));
        let opened = Opened {
            telemetry: builder.clone().build(),
            taken: Arc::clone(&told),
        };
        let port = ScriptedPort::answering([answering([&[&[1]]])]);
        run(read_orders(&runtime(&port, vec![Box::new(opened)]))).unwrap();
        assert_eq!(*told.lock().unwrap(), [taken], "{builder:?} {subscribed}");
    }
}

/// What a subscriber was asked while it was `counting`.
#[derive(Default)]
struct Asked {
    counting: AtomicBool,
    spans: AtomicU64,
    events: AtomicU64,
    /// How many invocations' spans it was given, `counting` or not.
    invocations: AtomicU64,
    /// The span that is current, once there is one.
    current: OnceLock<&'static Metadata<'static>>,
}

impl Asked {
    fn count(&self, asked: &AtomicU64) {
        if self.counting.load(Ordering::Relaxed) {
            asked.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// A subscriber that takes everything and counts what it is asked of a span,
/// which holding another handle to one or letting go of it is too. The first span
/// it is given is the current one from then on.
struct Counting(Arc<Asked>);

impl Subscriber for Counting {
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, opened: &Attributes<'_>) -> Id {
        self.0.current.get_or_init(|| opened.metadata());
        self.0.count(&self.0.spans);
        if opened.metadata().name() == INVOCATION {
            self.0.invocations.fetch_add(1, Ordering::Relaxed);
        }
        Id::from_u64(1)
    }

    fn record(&self, _: &Id, _: &Record<'_>) {
        self.0.count(&self.0.spans);
    }

    fn record_follows_from(&self, _: &Id, _: &Id) {}

    fn event(&self, _: &Event<'_>) {
        self.0.count(&self.0.events);
    }

    fn enter(&self, _: &Id) {}

    fn exit(&self, _: &Id) {}

    fn clone_span(&self, id: &Id) -> Id {
        self.0.count(&self.0.spans);
        id.clone()
    }

    fn try_close(&self, _: Id) -> bool {
        self.0.count(&self.0.spans);
        false
    }

    fn current_span(&self) -> Current {
        let current = self.0.current.get();
        current.map_or_else(Current::none, |caller| {
            Current::new(Id::from_u64(1), caller)
        })
    }
}

/// A provider whose handlers count what `Telemetry` asks of the subscriber for
/// every event but those of the root itself.
struct Within {
    telemetry: Telemetry,
    asked: Arc<Asked>,
}

impl LifecycleProvider for Within {
    fn open(&self, root: &RootExecution) -> Result<Option<Box<dyn LifecycleHandler>>, BoxError> {
        let mut telling = self.telemetry.open(root)?.unwrap();
        let asked = Arc::clone(&self.asked);
        Ok(Some(Box::new(move |event: &ExecutionEvent<'_>| {
            let within = event.parent_activity_id().is_some();
            asked.counting.store(within, Ordering::Relaxed);
            let handled = telling.handle(event);
            asked.counting.store(false, Ordering::Relaxed);
            handled
        })))
    }
}

/// How often `telemetry` asks a subscriber about a span, and gives it a record,
/// while a transaction that is running writes three accounts.
fn asked_within(telemetry: Telemetry, written: Answer) -> [u64; 2] {
    let asked = Arc::new(Asked::default());
    let _installed = set_default(Counting(Arc::clone(&asked)));
    let within = Within {
        telemetry,
        asked: Arc::clone(&asked),
    };
    let port = ScriptedPort::answering([Answer::Proceed, Answer::Proceed, written]);
    let runtime = runtime(&port, vec![Box::new(within)]);
    let _ended = info_span!("caller").in_scope(|| run(writing(&runtime, 3, 0)));
    [&asked.spans, &asked.events].map(|count| count.load(Ordering::Relaxed))
}

#[test]
fn a_handle_to_the_caller_s_span_is_counted_as_it_is_made_and_let_go_of() {
    let asked = Arc::new(Asked::default());
    let _installed = set_default(Counting(Arc::clone(&asked)));
    let _caller = info_span!("caller").entered();
    asked.counting.store(true, Ordering::Relaxed);
    drop(Span::current());
    asked.counting.store(false, Ordering::Relaxed);
    assert_eq!(asked.spans.load(Ordering::Relaxed), 2);
}

#[test]
fn an_activity_with_nothing_to_log_asks_no_subscriber_where_spans_are_off() {
    let logging = || Telemetry::builder().spans(false).metrics(false).build();
    assert_eq!(asked_within(logging(), all_affected(3)), [0, 0]);
    let [spans, records] = asked_within(logging(), sqlstate("40P01"));
    assert_eq!(spans, 0);
    assert!(records > 0, "the failures are told");
    let [spans, _] = asked_within(Telemetry::new(), all_affected(3));
    assert!(spans > 0, "the count sees a span");
}

#[test]
fn no_recorder_is_called_where_metrics_are_off() {
    let metrics = MetricsCapture::default();
    let _recording = metrics.install();
    let telemetry = Telemetry::builder().metrics(false).build();
    let gauges = telemetry.pool_gauges();
    let port = ScriptedPort::answering([Answer::Proceed, Answer::Proceed, all_affected(2)]);
    traced(telemetry, &port, async |runtime| {
        writing(runtime, 2, 0).await.unwrap();
    });
    gauges.record();
    assert!(metrics.registered().is_empty());
    assert!(metrics.units().is_empty());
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

/// The metrics of `operation` over `port`, which are the one signal wanted.
fn measured(port: &ScriptedPort, operation: impl AsyncFnOnce(&Observed)) -> MetricsCapture {
    let metrics = MetricsCapture::default();
    let recorder = metrics.install();
    let telemetry = Telemetry::builder().spans(false).logs(false).build();
    run(operation(&runtime(port, vec![Box::new(telemetry)])));
    drop(recorder);
    metrics
}

/// The labels every metric of a pool of `database` has.
fn labels(database: &str, route: &str, purpose: &str) -> String {
    format!("parallax.database={database},parallax.route={route},parallax.pool_purpose={purpose}")
}

const GAUGES: [&str; 5] = [
    "parallax.connection_pool.min_size",
    "parallax.connection_pool.max_size",
    "parallax.connection_pool.managed",
    "parallax.connection_pool.idle",
    "parallax.connection_pool.waiting",
];

/// Every value each gauge of `pool` was set to.
fn gauges(metrics: &MetricsCapture, pool: &str) -> [Vec<f64>; 5] {
    GAUGES.map(|gauge| metrics.values(&format!("{gauge}{{{pool}}}")))
}

fn counting_pool(route: Route, purpose: PoolPurpose) -> Arc<CountingPool> {
    Arc::new(CountingPool {
        route,
        purpose,
        samples: Mutex::new(0),
    })
}

#[test]
fn a_pool_is_sampled_when_the_application_asks_and_never_otherwise() {
    let metrics = MetricsCapture::default();
    let _recorder = metrics.install();
    let telemetry = Telemetry::new();
    let asked = telemetry.pool_gauges();
    let pools = [
        (Route::Writer, PoolPurpose::Application),
        (Route::Reader, PoolPurpose::Application),
        (Route::Writer, PoolPurpose::Reservation),
    ];
    let mut observations = pools.map(|(route, purpose)| {
        let pool = counting_pool(route, purpose);
        telemetry.observe_pool(pool).unwrap()
    });
    let held = pools.map(|(route, purpose)| labels("default", route.name(), purpose.name()));
    let port = ScriptedPort::answering([answering([&[&[1]]])]);
    run(read_orders(&runtime(&port, vec![Box::new(telemetry)]))).unwrap();
    for pool in &held {
        assert_eq!(gauges(&metrics, pool), [const { Vec::new() }; 5], "{pool}");
    }

    asked.record();
    for pool in &held {
        let sampled = [1.0, 8.0, 4.0, 1.0, 2.0].map(|value| vec![value]);
        assert_eq!(gauges(&metrics, pool), sampled, "{pool}");
    }

    observations[1] = None;
    asked.clone().record();
    let samples = held
        .each_ref()
        .map(|pool| gauges(&metrics, pool)[3].clone());
    assert_eq!(samples, [vec![1.0, 2.0], vec![1.0], vec![1.0, 2.0]]);
}

#[test]
fn a_pool_that_cannot_be_read_sets_no_gauge_and_neither_does_one_unmeasured() {
    let metrics = MetricsCapture::default();
    let _recorder = metrics.install();
    let measuring = Telemetry::new();
    let _unreadable = measuring.observe_pool(Arc::new(UnreadablePool)).unwrap();
    let gone = counting_pool(Route::Reader, PoolPurpose::Application);
    drop(measuring.observe_pool(gone).unwrap());
    measuring.pool_gauges().record();
    let unmeasured = Telemetry::builder().metrics(false).build();
    let pool = counting_pool(Route::Writer, PoolPurpose::Application);
    assert!(unmeasured.observe_pool(pool).unwrap().is_none());
    unmeasured.pool_gauges().record();
    assert!(metrics.registered().is_empty());
    assert!(metrics.units().is_empty(), "nothing is described either");

    let pool = counting_pool(Route::Writer, PoolPurpose::Application);
    let _readable = measuring.observe_pool(pool).unwrap();
    measuring.pool_gauges().record();
    assert_eq!(metrics.units().len(), 9);
}

#[test]
fn two_databases_in_one_process_report_pools_of_their_own() {
    let metrics = MetricsCapture::default();
    let _recorder = metrics.install();
    let databases = ["orders", "ledger"];
    let _observations = databases.map(|name| {
        let telemetry = Telemetry::builder().database(name).build();
        let asked = telemetry.pool_gauges();
        let pool = counting_pool(Route::Writer, PoolPurpose::Application);
        let observation = telemetry.observe_pool(pool).unwrap();
        let port = ScriptedPort::answering([answering([&[&[1]]])]);
        run(read_orders(&runtime(&port, vec![Box::new(telemetry)]))).unwrap();
        asked.record();
        observation
    });
    for name in databases {
        let pool = labels(name, "writer", "application");
        let idle = metrics.values(&format!("parallax.connection_pool.idle{{{pool}}}"));
        assert_eq!(idle, [1.0], "{name}");
        let held = metrics.values(&format!("parallax.connection_pool.use_time{{{pool}}}"));
        assert_eq!(held.len(), 1, "{name}");
    }
}

#[test]
fn an_acquisition_that_names_no_route_is_timed_under_an_unknown_one() {
    let port = ScriptedPort::answering([Answer::Never]);
    let metrics = measured(&port, async |runtime| {
        dropped_after(1, read_orders(runtime));
    });
    let waited = format!(
        "parallax.connection_pool.wait_time\
        {{{},parallax.outcome=failed,parallax.acquisition_reason=preparation-failed}}",
        labels("default", "unknown", "application")
    );
    assert_eq!(metrics.values(&waited).len(), 1);
}

#[test]
fn a_failed_acquisition_is_timed_under_its_reason_whose_key_an_observed_pool_has() {
    let reasons = [
        AcquisitionReason::Timeout,
        AcquisitionReason::QueueRejected,
        AcquisitionReason::Closed,
        AcquisitionReason::Unavailable,
        AcquisitionReason::PreparationFailed,
        AcquisitionReason::AuthorizationFailed,
        AcquisitionReason::AuthenticationRefused,
        AcquisitionReason::CredentialsRefused,
    ];
    let refused =
        |reason| Answer::Failure(PortError::Acquisition(AcquisitionError::new(reason, None)));
    for reason in reasons {
        let port = ScriptedPort::answering([refused(reason)]);
        let metrics = measured(&port, async |runtime| {
            read_orders(runtime).await.unwrap_err();
        });
        let waited = format!(
            "parallax.connection_pool.wait_time\
            {{{},parallax.outcome=failed,parallax.acquisition_reason={}}}",
            labels("default", "writer", "application"),
            reason.name()
        );
        assert_eq!(metrics.values(&waited).len(), 1, "{waited}");
    }

    let telemetry = Telemetry::builder().spans(false).logs(false).build();
    let pool = counting_pool(Route::Writer, PoolPurpose::Application);
    let _observed = telemetry.observe_pool(pool).unwrap();
    let built = Arc::new(Mutex::new(Vec::new()));
    let noted = Arc::clone(&built);
    let watched = Watched {
        telemetry,
        seen: Arc::new(
            move |event: &ExecutionEvent<'_>, allocated: AllocationInfo| {
                if matches!(event, ExecutionEvent::AcquisitionFinished(_)) {
                    noted.lock().unwrap().push(allocated.count_total > 0);
                }
            },
        ),
    };
    let port = ScriptedPort::answering(reasons.map(refused));
    let runtime = runtime(&port, vec![Box::new(watched)]);
    for _ in reasons {
        run(read_orders(&runtime)).unwrap_err();
    }
    assert_eq!(*built.lock().unwrap(), [false; 8]);
}

#[test]
fn a_failed_invocation_is_timed_once_whatever_the_calls_it_carries() {
    let failing = ScriptedPort::answering([answering([&[&[1]]]), sqlstate("40P01")]);
    let metrics = measured(&failing, async |runtime| {
        read(runtime, &["items", "notes"], || Ok(()))
            .await
            .unwrap_err();
    });
    let failed = metrics.values(
        "parallax.database_calls\
        {parallax.database=default,parallax.call_kind=read,parallax.outcome=failed}",
    );
    assert_eq!(failed, [1.0; 2]);
    for (outcome, invocation) in [("completed", "the orders"), ("failed", "both their lists")] {
        let timed = format!(
            "parallax.database_invocation.duration\
            {{parallax.database=default,parallax.call_kind=read,parallax.outcome={outcome}}}"
        );
        assert_eq!(metrics.values(&timed).len(), 1, "{invocation}");
    }
}

#[test]
fn an_invocation_whose_calls_end_differently_is_timed_once_by_how_it_ended() {
    for (answer, invocation, calls) in [
        (
            second_failed(),
            "failed",
            ["completed", "failed", "not-executed"],
        ),
        (
            interrupted(1, 1),
            "unconfirmed",
            ["completed", "not-executed", "unconfirmed"],
        ),
    ] {
        let port = ScriptedPort::answering([Answer::Proceed, Answer::Proceed, answer]);
        let metrics = measured(&port, async |runtime| {
            writing(runtime, 3, 0).await.unwrap_err();
        });
        let of_writes = |metric: &str, outcome: &str| {
            format!(
                "{metric}{{parallax.database=default,parallax.call_kind=write,\
                parallax.outcome={outcome}}}"
            )
        };
        let registered = metrics.registered();
        let named = |metric: &str| -> Vec<String> {
            let of_metric = registered.iter().filter(|name| name.starts_with(metric));
            of_metric.cloned().collect()
        };
        let duration = "parallax.database_invocation.duration";
        let timed = of_writes(duration, invocation);
        assert_eq!(named(duration), [timed.as_str()]);
        assert_eq!(metrics.values(&timed).len(), 1);

        let counted = "parallax.database_calls";
        assert_eq!(
            named(counted),
            calls.map(|outcome| of_writes(counted, outcome))
        );
        for call in named(counted) {
            assert_eq!(metrics.values(&call), [1.0], "{call}");
        }
    }
}
