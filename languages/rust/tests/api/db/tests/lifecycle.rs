mod common;

use std::error::Error as _;
use std::future::{Future, IntoFuture as _};
use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::task::{Context, Poll, Waker};

use common::{
    AppError, TestDatabase, Wallet, adapter, app_failure, binding, database, failure, model,
};
use futures_util::StreamExt as _;
use parallax::prelude::*;
use parallax::{
    BoxError, Database, Error, ErrorKind, ExecutionEvent, LifecycleHandler, LifecycleProvider,
    RootExecution, RootExecutionKind, ScopedDatabase, Wire,
};
use parallax_lifecycle_recorder::{LifecycleRecorder, RecordedEvent};
use tokio::sync::mpsc::UnboundedSender;

async fn observed(database: &TestDatabase, provider: impl LifecycleProvider) -> ScopedDatabase {
    Database::connect(adapter(database), model(), binding())
        .add_lifecycle_provider(provider)
        .await
        .unwrap()
        .using_database_login()
}

async fn recorded(database: &TestDatabase) -> (LifecycleRecorder, ScopedDatabase) {
    let recorder = LifecycleRecorder::default();
    let scope = observed(database, recorder.clone()).await;
    (recorder, scope)
}

const A_READ: [&str; 8] = [
    "readStarted 1",
    "acquisitionStarted 2<1",
    "acquisitionFinished 2<1 acquired",
    "databaseCallStarted 3<1",
    "databaseCallFinished 3<1 readCompleted",
    "releaseStarted 4<1",
    "releaseFinished 4<1",
    "readFinished 1 completed",
];

fn last(recorder: &LifecycleRecorder) -> RecordedEvent {
    recorder.events().pop().unwrap()
}

/// What `operation` comes to at its first poll, as a callback that cannot
/// wait runs it.
fn at_once<T>(operation: impl Future<Output = T>) -> T {
    match pin!(operation).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(answer) => answer,
        Poll::Pending => panic!("the operation waits"),
    }
}

/// A provider each of whose handlers does what it holds on its first event.
struct OnStart<F>(F);

impl<F> LifecycleProvider for OnStart<F>
where
    F: Fn() -> Result<(), BoxError> + Clone + Send + Sync + 'static,
{
    fn open(&self, _: &RootExecution) -> Result<Option<Box<dyn LifecycleHandler>>, BoxError> {
        let act = self.0.clone();
        Ok(Some(Box::new(move |event: &ExecutionEvent<'_>| {
            if event.sequence() == 1 { act() } else { Ok(()) }
        })))
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn typed_and_wire_reads_report_what_they_ran() {
    let database = database().await;
    let (recorder, db) = recorded(&database).await;
    db.find(Wallet::filter(|w| w.id.eq(2))).await.unwrap();
    assert_eq!(recorder.transcript(), A_READ);
    let events = recorder.events();
    assert_eq!(events[0].field("purpose"), Some("typed"));
    assert_eq!(events[0].field("target"), Some("Wallet"));
    assert_eq!(events[2].field("route"), Some("writer"));
    let sql = events[3].field("sql").unwrap();
    assert!(
        sql.starts_with("select") && sql.contains("px.wallet"),
        "{sql}"
    );
    assert_eq!(events[4].field("returnedRows"), Some("1"));
    assert_eq!(events[6].field("cleanup"), Some("Returned"));
    assert!(events[2].nanos("durationNs") > Some(0));
    assert!(events[4].nanos("durationNs") > Some(0));
    assert!(events[6].nanos("holdDurationNs") > events[4].nanos("durationNs"));

    db.find(Wire::query("Wallet")).await.unwrap();
    let wire = &recorder.events()[8..];
    assert_eq!(wire[0].field("purpose"), Some("wire"));
    assert_eq!(wire[4].field("returnedRows"), Some("2"));
    let kinds: Vec<_> = recorder.roots().iter().map(RootExecution::kind).collect();
    assert_eq!(kinds, [RootExecutionKind::Read; 2]);
}

#[tokio::test(flavor = "multi_thread")]
async fn every_installed_provider_observes_the_read() {
    let database = database().await;
    let recorders = [LifecycleRecorder::default(), LifecycleRecorder::default()];
    let db = Database::connect(adapter(&database), model(), binding())
        .add_lifecycle_provider(recorders[0].clone())
        .add_lifecycle_provider(recorders[1].clone())
        .await
        .unwrap()
        .using_database_login();
    db.find(Wallet::all()).await.unwrap();
    assert_eq!(recorders[0].transcript(), A_READ);
    assert_eq!(recorders[0].events(), recorders[1].events());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_refused_before_it_acquires_is_no_root() {
    let database = database().await;
    let (recorder, db) = recorded(&database).await;
    failure(db.find(Wire::query("Nothing")).await);
    assert_eq!(recorder.roots(), []);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_that_finds_no_result_fails_as_its_caller_sees_it() {
    let database = database().await;
    let (recorder, db) = recorded(&database).await;
    let none = || Wallet::filter(|w| w.id.eq(9));
    assert_eq!(db.find(none()).optional().await.unwrap().map(drop), None);
    assert_eq!(recorder.transcript(), A_READ);
    let error = db.find(none()).one().await.unwrap_err();
    assert_eq!(
        (error.kind(), error.code()),
        (ErrorKind::NoResult, "no-result-found")
    );
    assert!(error.edition().is_some());
    let finished = last(&recorder);
    assert_eq!(finished.to_string(), "readFinished 1 failed");
    assert_eq!(finished.field("code"), Some("no-result-found"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_statement_reports_what_the_database_said() {
    let database = database().await;
    let (recorder, db) = recorded(&database).await;
    database.query("drop table px.wallet").await;
    let error = db.find(Wallet::all()).await.unwrap_err();
    let events = recorder.events();
    assert_eq!(events[4].to_string(), "databaseCallFinished 3<1 failed");
    assert_eq!(events[4].field("nativeCode"), Some("42P01"));
    assert_eq!(events[4].field("code"), Some(error.code()));
    assert!(
        events[4]
            .field("causeChain")
            .unwrap()
            .contains("\ncaused by: ")
    );
    assert_eq!(events[7].to_string(), "readFinished 1 failed caused by 3");
}

#[tokio::test(flavor = "multi_thread")]
async fn stored_data_that_cannot_be_published_fails_the_read_after_its_release() {
    let database = database().await;
    let (recorder, db) = recorded(&database).await;
    common::store_null(&database, "wallet", "owner", 1).await;
    let error = db.find(Wallet::all()).await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidData);
    assert_eq!(recorder.transcript()[..7], A_READ[..7]);
    let finished = last(&recorder);
    assert_eq!(finished.to_string(), "readFinished 1 failed");
    assert_eq!(finished.field("code"), Some(error.code()));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_provider_that_fails_to_open_refuses_the_read_with_its_error() {
    struct Failing;

    impl LifecycleProvider for Failing {
        fn open(&self, _: &RootExecution) -> Result<Option<Box<dyn LifecycleHandler>>, BoxError> {
            Err("the exporter is gone".into())
        }
    }

    let database = database().await;
    let db = observed(&database, Failing).await;
    let error = db.find(Wallet::all()).await.unwrap_err();
    assert_eq!(
        (error.kind(), error.code()),
        (ErrorKind::Usage, "lifecycle-provider-failed")
    );
    assert_eq!(error.source().unwrap().to_string(), "the exporter is gone");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_handler_may_begin_nothing_on_the_database_it_observes() {
    let database = database().await;
    let slot = Arc::new(OnceLock::<ScopedDatabase>::new());
    let codes = Arc::new(Mutex::new(Vec::new()));
    let provider = {
        let (slot, codes) = (Arc::clone(&slot), Arc::clone(&codes));
        OnStart(move || {
            let db = slot.get().unwrap();
            let read = at_once(db.find(Wallet::all()).into_future());
            let ran = at_once(db.transact(async |_| Ok::<_, AppError>(())));
            let viewed = at_once(db.read_only(async |_| Ok::<_, AppError>(())));
            let paged = at_once(async {
                let mut stream = pin!(db.stream(Wallet::all()));
                stream.next().await.unwrap()
            });
            codes.lock().unwrap().extend([
                failure(read).1,
                app_failure(ran).1,
                app_failure(viewed).1,
                failure(paged).1,
            ]);
            Ok(())
        })
    };
    let db = observed(&database, provider).await;
    assert!(slot.set(db.clone()).is_ok());
    // Inside a transaction too, where a transaction begun is nested besides.
    db.transact(async |_| Ok::<_, AppError>(db.find(Wallet::all()).await?.len()))
        .await
        .unwrap();
    assert_eq!(*codes.lock().unwrap(), ["lifecycle-reentered"; 4]);
}

/// Sends the number of wallets `db` reads.
async fn count(db: ScopedDatabase, counted: UnboundedSender<Result<usize, Error>>) {
    let found = db.find(Wallet::all()).await;
    counted.send(found.map(|found| found.len())).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_handler_s_task_reads_the_database_it_observes() {
    let database = database().await;
    let slot = Arc::new(OnceLock::<ScopedDatabase>::new());
    let (sender, mut read) = tokio::sync::mpsc::unbounded_channel();
    let provider = {
        let slot = Arc::clone(&slot);
        let spawned = Arc::new(AtomicBool::new(false));
        OnStart(move || {
            if !spawned.swap(true, Ordering::SeqCst) {
                tokio::spawn(count(slot.get().unwrap().clone(), sender.clone()));
            }
            Ok(())
        })
    };
    let db = observed(&database, provider).await;
    assert!(slot.set(db.clone()).is_ok());
    db.find(Wallet::all()).await.unwrap();
    assert_eq!(read.recv().await.unwrap().unwrap(), 2);
}
