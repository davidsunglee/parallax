//! What `Telemetry` tells of an application's work on its own database, on the
//! subscriber and the recorder the application installed.

mod common;

use common::{TestDatabase, Wallet, adapter, binding, database, failure, model};
use futures_util::StreamExt as _;
use parallax::prelude::*;
use parallax::{Database, ErrorKind, ScopedDatabase, Wire};
use parallax_fixture_db::{PINNED_POSTGRES, provisioner};
use parallax_postgres::PostgresAdapter;
use parallax_telemetry::{LIFECYCLE_TARGET, Telemetry};
use parallax_telemetry_capture::{CapturedSpan, MetricsCapture, TraceCapture};
use tracing::{Instrument as _, Level, info_span};

async fn told(database: &TestDatabase, telemetry: Telemetry) -> ScopedDatabase {
    Database::connect(adapter(database), model(), binding())
        .add_lifecycle_provider(telemetry)
        .await
        .unwrap()
        .using_database_login()
}

/// The names of the spans `capture` holds, each after its parent's.
fn paths(capture: &TraceCapture) -> Vec<String> {
    let spans = capture.spans();
    let path = |span: &CapturedSpan| {
        let parent = span.parent.map_or("", |parent| spans[parent].name);
        format!("{parent}/{}", span.name)
    };
    spans.iter().map(path).collect()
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
        paths(&capture),
        [
            "/request",
            "request/parallax.read",
            "parallax.read/parallax.acquisition",
            "parallax.read/parallax.database_call",
            "parallax.read/parallax.release",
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
            .find(|span| span.name == "parallax.database_call")
            .unwrap();
        assert_eq!(call.fields["db.response.status_code"], "23505");
        assert_eq!(call.fields["parallax.outcome"], "failed");
        assert_eq!(call.fields.contains_key("exception.message"), shown);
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
    let spans = capture.spans();
    assert!(spans.iter().all(|span| span.closed));
    assert_eq!(paths(&capture)[1], "request/parallax.stream");
    assert_eq!(spans[1].fields["parallax.outcome"], "closed-early");
}

#[derive(Entity, Debug, Clone, PartialEq)]
#[parallax(table = "badge")]
struct Badge {
    #[parallax(primary_key, key_sequence("badge_ids", batch_size = 2))]
    id: i64,
    holder: String,
}

#[tokio::test]
async fn each_pool_s_gauges_stand_as_its_last_connection_left_them() {
    let metrics = MetricsCapture::default();
    let _recorder = metrics.install();
    let model = TypedModel::builder().entity::<Badge>().build().unwrap();
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    database
        .create_tables(model.domain_model(), binding())
        .await;
    let adapter = PostgresAdapter::builder(database.endpoint().max_size(3)).build();
    let db = Database::connect(adapter, model, binding())
        .add_lifecycle_provider(Telemetry::new())
        .await
        .unwrap()
        .using_database_login();
    let gauge = |name: &str, purpose: &str| {
        metrics.values(&format!("{name}{{route=writer,purpose={purpose}}}"))
    };
    let managed = "parallax.connection_pool.managed";
    let idle = "parallax.connection_pool.idle";

    db.find(Badge::all()).await.unwrap();
    assert_eq!(gauge("db.client.connection.max", "application"), [3.0; 2]);
    assert_eq!(gauge(managed, "reservation"), [0.0; 0]);
    let [held, returned] = gauge(idle, "application")[..] else {
        panic!("an acquisition and a release each sample the pool");
    };
    assert!(held < returned, "{held} {returned}");

    db.transact(async |tx| {
        let badge = Wire::object("Badge").set("holder", "Bo".to_owned());
        tx.insert(badge).await.map(drop)
    })
    .await
    .unwrap();
    assert_eq!(gauge(managed, "reservation").len(), 2);
    assert_eq!(gauge(managed, "application").len(), 4);
}
