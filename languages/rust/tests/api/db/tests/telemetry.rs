//! What `Telemetry` tells of an application's work on its own database, on the
//! subscriber and the recorder the application installed.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::future::IntoFuture as _;

use common::{TestDatabase, Wallet, adapter, binding, database, drained, failure, model};
use futures_util::StreamExt as _;
use parallax::prelude::*;
use parallax::{Database, ErrorKind, ScopedDatabase, Wire};
use parallax_fixture_db::{PINNED_POSTGRES, provisioner};
use parallax_postgres::PostgresAdapter;
use parallax_telemetry::{LIFECYCLE_TARGET, Telemetry};
use parallax_telemetry_capture::{CapturedSpan, MetricsCapture, TraceCapture, fields};
use tracing::{Instrument as _, Level, info_span};

async fn told(database: &TestDatabase, telemetry: Telemetry) -> ScopedDatabase {
    Database::connect(adapter(database), model(), binding())
        .add_lifecycle_provider(telemetry)
        .await
        .unwrap()
        .using_database_login()
}

/// Reads two wallets, then amends each in a field of its own, which one
/// invocation of two statements stores, in a transaction of its caller's span.
async fn amending(telemetry: Telemetry) {
    let database = database().await;
    let db = told(&database, telemetry).await;
    let work = db.transact(async |tx| {
        let wallets = tx.find(Wallet::all().order_by(|w| w.id.asc())).await?;
        let [ada, grace] = [0, 1].map(|at| wallets.iter().nth(at).unwrap());
        tx.amend(ada.edit(|w| w.balance.set(7))).await?;
        tx.amend(grace.edit(|w| w.note.set("spent".to_owned())))
            .await
    });
    work.into_future()
        .instrument(info_span!("caller"))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_read_is_traced_in_its_caller_s_span_with_the_statement_it_ran() {
    let database = database().await;
    let db = told(&database, Telemetry::new()).await;
    let capture = TraceCapture::default();
    let _installed = capture.install();
    let read = db.find(Wallet::filter(|w| w.owner.eq("grace".to_owned())));
    let found = read
        .into_future()
        .instrument(info_span!("request"))
        .await
        .unwrap();
    assert_eq!(found.iter().count(), 1);
    assert_eq!(
        capture.outline(),
        [
            "request",
            "  parallax.read completed",
            "    parallax.acquisition acquired",
            "    parallax.database_invocation completed",
            "    parallax.release returned",
        ]
    );
    let spans = capture.spans();
    assert_eq!(spans[1].fields["parallax.target"], "Wallet");
    assert_eq!(spans[1].fields["parallax.purpose"], "typed");
    assert_eq!(spans[3].fields["parallax.returned_rows"], "1");
    let sql = &spans[3].fields["db.query.text"];
    assert!(sql.contains("px.wallet"), "{sql}");
    let [summary] = &capture.records()[..] else {
        panic!("a read that succeeds is one record");
    };
    assert_eq!(
        (summary.level, summary.target, summary.span),
        (Level::INFO, LIFECYCLE_TARGET, Some(1))
    );
    let everything = format!("{spans:?}{summary:?}");
    assert!(!everything.contains("grace"), "{everything}");
}

#[tokio::test]
async fn a_refused_write_is_told_without_what_it_bound() {
    let database = database().await;
    for shown in [false, true] {
        let telemetry = Telemetry::builder().failure_text(shown).build();
        let db = told(&database, telemetry).await;
        let capture = TraceCapture::default();
        let _installed = capture.install();
        let taken = Wallet {
            id: 1,
            owner: "eve-the-owner".to_owned(),
            balance: 7,
            note: None,
        };
        let refused = db.transact(async |tx| tx.insert(taken.clone()).await.map(drop));
        assert_eq!(failure(refused.await).0, ErrorKind::Database);
        let call = capture
            .spans()
            .into_iter()
            .find(|span| span.name == "parallax.database_invocation")
            .unwrap();
        assert_eq!(call.fields["db.response.status_code"], "23505");
        assert_eq!(call.fields["parallax.outcome"], "failed");
        let failed = capture.spans().into_iter().map(|span| span.fields);
        let failed = failed.filter(|fields| fields.contains_key("error.type"));
        let failed: Vec<_> = failed
            .chain(capture.records().into_iter().map(|record| record.fields))
            .collect();
        assert!(failed.len() > 2, "{failed:?}");
        for told in &failed {
            let texts = ["exception.message", "exception.stacktrace"];
            let [message, chain] = fields(told, texts);
            assert_eq!(message.is_some_and(|text| !text.is_empty()), shown);
            let of_the_database = chain.is_some_and(|text| text.contains("duplicate key"));
            assert_eq!(of_the_database, shown, "{told:?}");
        }
        let everything = format!("{:?}{:?}", capture.spans(), capture.records());
        assert!(!everything.contains("eve-the-owner"), "{everything}");
        assert_eq!(everything.contains("exception"), shown, "{everything}");
    }
}

#[tokio::test]
async fn a_stream_dropped_after_its_caller_returned_still_ends_under_the_caller() {
    let database = database().await;
    let db = told(&database, Telemetry::new()).await;
    let capture = TraceCapture::default();
    let _installed = capture.install();
    let mut stream = Box::pin(db.stream(Wallet::all()));
    let first = stream.next().instrument(info_span!("request")).await;
    first.unwrap().unwrap();
    assert!(!capture.spans()[0].closed);
    drop(stream);
    assert_eq!(
        capture.outline()[..2],
        ["request", "  parallax.stream closed-early"]
    );
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "badge")]
struct Badge {
    #[parallax(primary_key, key_sequence("badge_ids", batch_size = 2))]
    id: i64,
    holder: String,
}

#[tokio::test]
async fn each_pool_s_gauges_say_what_it_held_as_they_were_last_asked_for() {
    let metrics = MetricsCapture::default();
    let _recorder = metrics.install();
    let model = TypedModel::builder().entity::<Badge>().build().unwrap();
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    database
        .create_tables(model.domain_model(), binding())
        .await;
    let adapter = PostgresAdapter::builder(database.endpoint().max_size(3)).build();
    let telemetry = Telemetry::new();
    let gauges = telemetry.pool_gauges();
    let database = Database::connect(adapter, model, binding())
        .add_lifecycle_provider(telemetry)
        .await
        .unwrap();
    let db = database.using_database_login();
    let gauge = |name: &str, purpose: &str| {
        metrics.values(&format!(
            "{name}{{parallax.database=default,parallax.route=writer,parallax.pool_purpose={purpose}}}"
        ))
    };
    let managed = "parallax.connection_pool.managed";
    let idle = "parallax.connection_pool.idle";

    db.find(Badge::all()).await.unwrap();
    assert_eq!(gauge(managed, "application"), [0.0; 0]);
    gauges.record();
    assert_eq!(
        gauge("parallax.connection_pool.max_size", "application"),
        [3.0]
    );
    assert_eq!(gauge(idle, "application"), [1.0]);
    assert_eq!(gauge(managed, "reservation"), [0.0]);

    db.transact(async |tx| {
        let badge = Wire::object("Badge").set("holder", "Bo".to_owned());
        tx.insert(badge).await?;
        gauges.record();
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    let [open, leased] = gauge(idle, "application")[..] else {
        panic!("one sample beside the transaction's connection, and one before it");
    };
    assert!(leased < open, "{leased} {open}");
    assert_eq!(gauge(managed, "reservation"), [0.0, 1.0]);

    drop((db, database));
    gauges.record();
    assert_eq!(gauge(managed, "application").len(), 2);
}

#[tokio::test]
async fn each_activity_has_a_span_under_the_one_it_runs_in() {
    let capture = TraceCapture::default();
    let _installed = capture.install();
    amending(Telemetry::new()).await;
    assert_eq!(
        capture.outline(),
        [
            "caller",
            "  parallax.transaction_invocation committed",
            "    parallax.transaction_attempt committed",
            "      parallax.acquisition acquired",
            "      parallax.read completed",
            "        parallax.database_invocation completed",
            "      parallax.flush completed",
            "        parallax.database_invocation completed",
            "      parallax.release returned",
        ]
    );
    let spans = &capture.spans()[1..];
    let execution = |span: &CapturedSpan| span.fields["parallax.execution_id"].clone();
    for span in spans {
        assert_eq!(span.target, LIFECYCLE_TARGET);
        assert_eq!(execution(span), execution(&spans[0]));
    }
}

#[tokio::test]
async fn each_span_holds_what_its_activity_states() {
    let capture = TraceCapture::default();
    let _installed = capture.install();
    amending(Telemetry::new()).await;
    let invocation = capture.span("parallax.transaction_invocation");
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
            Some("10"),
            None
        ]
    );
    let attempt = capture.span("parallax.transaction_attempt");
    assert!(attempt.fields.contains_key("parallax.edition"));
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
        [Some("writer-only"), Some("writer"), None]
    );
    assert!(acquisition.fields.contains_key("parallax.duration_ns"));
    let flush = capture.span("parallax.flush");
    assert_eq!(flush.fields["parallax.trigger"], "pre-commit");
    let release = capture.span("parallax.release");
    assert!(release.fields.contains_key("parallax.hold_duration_ns"));

    let invocations = capture.spans_named("parallax.database_invocation");
    let facts = [
        "otel.kind",
        "parallax.call_kind",
        "parallax.target",
        "db.operation.batch.size",
        "parallax.returned_rows",
        "parallax.affected_rows",
    ];
    let facts: Vec<_> = invocations
        .iter()
        .map(|invocation| fields(&invocation.fields, facts))
        .collect();
    let [client, wallet, two] = ["client", "Wallet", "2"].map(Some);
    assert_eq!(
        facts,
        [
            [client, Some("read"), wallet, None, two, None],
            [client, Some("write"), wallet, two, None, two],
        ]
    );
}

#[tokio::test]
async fn a_success_is_one_record_that_sums_the_root() {
    let capture = TraceCapture::default();
    let _installed = capture.install();
    let metrics = MetricsCapture::default();
    let _recorder = metrics.install();
    amending(Telemetry::new()).await;
    let invocation = "parallax.transaction_invocation";
    let message = "transaction committed".to_owned();
    assert_eq!(capture.written(), [(Level::INFO, invocation, message)]);
    let summary = &capture.records()[0];
    assert_eq!(summary.target, LIFECYCLE_TARGET);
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
        fields(&summary.fields, totals),
        ["1", "1", "1", "0", "3", "2", "2"].map(Some)
    );
    let nanoseconds = |fields: &BTreeMap<_, String>, name| fields[name].parse::<u64>().unwrap();
    let invocations = capture.spans_named("parallax.database_invocation");
    let spent = invocations
        .iter()
        .map(|invocation| nanoseconds(&invocation.fields, "parallax.duration_ns"))
        .sum::<u64>();
    assert_eq!(
        nanoseconds(&summary.fields, "parallax.database_duration_ns"),
        spent,
        "the two writes are one invocation, whose duration is counted once"
    );
    for (kind, statements) in [("read", 1), ("write", 2)] {
        let of_kind = format!("parallax.database=default,parallax.call_kind={kind}");
        let calls = format!("parallax.database_calls{{{of_kind},parallax.outcome=completed}}");
        assert_eq!(metrics.values(&calls), vec![1.0; statements]);
        let timed = format!(
            "parallax.database_invocation.duration{{{of_kind},parallax.outcome=completed}}"
        );
        assert_eq!(metrics.values(&timed).len(), 1);
    }
}

#[tokio::test]
async fn a_stream_s_span_holds_each_page_s() {
    let database = database().await;
    let db = told(&database, Telemetry::new()).await;
    let capture = TraceCapture::default();
    let _installed = capture.install();
    let mut wallets = db.stream(Wallet::all()).page_size(1);
    let (delivered, ended) = drained(&mut wallets).await;
    assert_eq!((delivered.len(), ended.is_none()), (2, true));
    let page = [
        "  parallax.stream_batch completed",
        "    parallax.acquisition acquired",
        "    parallax.database_invocation completed",
        "    parallax.release returned",
    ];
    let outline = capture.outline();
    assert_eq!(outline[0], "parallax.stream exhausted");
    assert_eq!(outline[1..], [page, page].concat());
    let stream = capture.span("parallax.stream");
    let edition = wallets.edition().map(ToString::to_string);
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
        [Some("Wallet"), Some("typed"), Some("1"), edition.as_deref()]
    );
}

#[tokio::test]
async fn the_span_a_subscriber_refuses_leaves_its_children_to_its_own_parent() {
    let database = database().await;
    let db = told(&database, Telemetry::new()).await;
    let capture = TraceCapture::default();
    let _installed = capture.install_refusing("parallax.read");
    db.find(Wallet::all())
        .into_future()
        .instrument(info_span!("caller"))
        .await
        .unwrap();
    assert_eq!(
        capture.outline(),
        [
            "caller",
            "  parallax.acquisition acquired",
            "  parallax.database_invocation completed",
            "  parallax.release returned",
        ]
    );
    let summary = (Level::INFO, "caller", "read completed".to_owned());
    assert_eq!(capture.written(), [summary]);
}

#[tokio::test]
async fn a_call_that_failed_is_logged_under_its_parent_where_its_invocation_s_span_is_refused() {
    let database = database().await;
    database
        .query("alter table px.wallet add check (balance >= 0)")
        .await;
    let db = told(&database, Telemetry::new()).await;
    let capture = TraceCapture::default();
    let _installed = capture.install_refusing("parallax.database_invocation");
    let overdrawn = db.transact(async |tx| {
        let wallets = tx.find(Wallet::all().order_by(|w| w.id.asc())).await?;
        let [ada, grace] = [0, 1].map(|at| wallets.iter().nth(at).unwrap());
        tx.amend(ada.edit(|w| w.balance.set(-1))).await?;
        tx.amend(grace.edit(|w| w.note.set("spent".to_owned())))
            .await
    });
    assert_eq!(failure(overdrawn.await).0, ErrorKind::Database);
    assert!(
        capture
            .spans_named("parallax.database_invocation")
            .is_empty()
    );
    let failed = "database call failed".to_owned();
    assert_eq!(
        capture.written()[0],
        (Level::DEBUG, "parallax.flush", failed)
    );
}

#[tokio::test]
async fn an_activity_whose_span_is_refused_says_nothing_where_it_succeeds() {
    let capture = TraceCapture::default();
    let _installed = capture.install_refusing("parallax.flush");
    amending(Telemetry::new()).await;
    assert_eq!(
        capture.outline(),
        [
            "caller",
            "  parallax.transaction_invocation committed",
            "    parallax.transaction_attempt committed",
            "      parallax.acquisition acquired",
            "      parallax.read completed",
            "        parallax.database_invocation completed",
            "      parallax.database_invocation completed",
            "      parallax.release returned",
        ]
    );
    let summary = "transaction committed".to_owned();
    assert_eq!(
        capture.written(),
        [(Level::INFO, "parallax.transaction_invocation", summary)]
    );
}

#[tokio::test]
async fn a_root_stays_with_the_subscriber_it_opened_under() {
    let database = database().await;
    for spans in [true, false] {
        let telemetry = Telemetry::builder().spans(spans).build();
        let db = told(&database, telemetry).await;
        let (first, second) = (TraceCapture::default(), TraceCapture::default());
        let mut wallets = Box::pin(db.stream(Wallet::all()).page_size(1));
        let opened = first.install();
        let read = wallets.next().instrument(info_span!("request")).await;
        read.unwrap().unwrap();
        drop(opened);
        let resumed = second.install();
        wallets.next().await.unwrap().unwrap();
        drop(resumed);
        drop(wallets);

        assert_eq!((second.spans().len(), second.records().len()), (0, 0));
        let batches = first.spans_named("parallax.stream_batch").len();
        assert_eq!(batches, if spans { 2 } else { 0 });
        assert!(first.outline().len() > batches);
        let under = if spans { "parallax.stream" } else { "request" };
        let summary = (Level::INFO, under, "stream closed-early".to_owned());
        assert_eq!(first.written(), [summary]);
    }
}

#[tokio::test]
async fn each_signal_is_switched_off_alone() {
    let database = database().await;
    let recorded = async |telemetry: Telemetry| {
        let db = told(&database, telemetry).await;
        let metrics = MetricsCapture::default();
        let _recorder = metrics.install();
        let capture = TraceCapture::default();
        let _installed = capture.install();
        db.find(Wallet::all()).await.unwrap();
        [
            !capture.spans().is_empty(),
            !capture.records().is_empty(),
            !metrics.names().is_empty(),
        ]
    };
    let builder = Telemetry::builder;
    let untraced = || builder().spans(false).logs(false);
    for (telemetry, signals) in [
        (builder(), [true, true, true]),
        (builder().spans(false), [false, true, true]),
        (builder().logs(false), [true, false, true]),
        (builder().metrics(false), [true, true, false]),
        (untraced(), [false, false, true]),
        (untraced().metrics(false), [false, false, false]),
    ] {
        assert_eq!(recorded(telemetry.build()).await, signals);
    }
}

#[tokio::test]
async fn the_text_of_a_statement_is_left_out_on_request() {
    let database = database().await;
    let telemetry = Telemetry::builder().statement_text(false).build();
    let db = told(&database, telemetry).await;
    let capture = TraceCapture::default();
    let _installed = capture.install();
    db.find(Wallet::all()).await.unwrap();
    let call = capture.span("parallax.database_invocation");
    assert!(!call.fields.contains_key("db.query.text"));
    let everything = format!("{:?}{:?}", capture.spans(), capture.records());
    assert!(!everything.contains("select"), "{everything}");
}

#[tokio::test]
async fn a_connection_is_measured_as_it_is_waited_for_and_held() {
    let database = database().await;
    let telemetry = Telemetry::new();
    let gauges = telemetry.pool_gauges();
    let db = told(&database, telemetry).await;
    let metrics = MetricsCapture::default();
    let _recorder = metrics.install();
    db.find(Wallet::all()).await.unwrap();
    let waited = "parallax.connection_pool.wait_time\
        {parallax.database=default,parallax.route=writer,parallax.pool_purpose=application,\
        parallax.outcome=acquired}";
    assert_eq!(metrics.values(waited).len(), 1);
    let held = "parallax.connection_pool.use_time\
        {parallax.database=default,parallax.route=writer,parallax.pool_purpose=application}";
    assert_eq!(metrics.values(held).len(), 1);

    gauges.record();
    let units = metrics.units();
    let recorded = metrics.names();
    let recorded: BTreeSet<_> = recorded
        .iter()
        .map(|name| name.split('{').next().unwrap())
        .collect();
    let described: BTreeSet<_> = units.keys().map(String::as_str).collect();
    assert_eq!(recorded, described);
}
