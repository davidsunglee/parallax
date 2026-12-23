mod common;

use std::error::Error as _;
use std::future::{Future, IntoFuture as _, poll_fn};
use std::pin::{Pin, pin};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::task::{Context, Poll, Waker};

use common::{
    AppError, Reading, TestDatabase, Wallet, adapter, app_failure, binding, database, failure,
    model,
};
use futures_util::StreamExt as _;
use parallax::prelude::*;
use parallax::{
    BoxError, Database, Error, ErrorKind, ExecutionEvent, LifecycleHandler, LifecycleProvider,
    Node, RootExecution, RootExecutionKind, ScopedDatabase, SnapshotStream, TxnContext, Wire,
};
use parallax_lifecycle_recorder::{LifecycleRecorder, RecordedEvent};
use tokio::sync::Notify;
use tokio::sync::mpsc::UnboundedSender;
use tokio::task::yield_now;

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

const BEGUN: [&str; 4] = [
    "transactionInvocationStarted 1",
    "transactionAttemptStarted 2<1",
    "acquisitionStarted 3<2",
    "acquisitionFinished 3<2 acquired",
];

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
            let read = at_once(db.find(Wire::query("Nothing")).into_future());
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
    // By the handler of the transaction, and by that of the read.
    assert_eq!(*codes.lock().unwrap(), ["lifecycle-reentered"; 8]);
}

/// An operation begun outside a callback, for a handler to go on with.
type Retained<T> = Arc<Mutex<Option<T>>>;

/// A scope whose handlers each do `inside` to what `retained` holds, once.
async fn resuming<T: Send + 'static>(
    database: &TestDatabase,
    retained: &Retained<T>,
    inside: impl Fn(&mut T) + Clone + Send + Sync + 'static,
) -> ScopedDatabase {
    let retained = Arc::clone(retained);
    let provider = OnStart(move || {
        if let Some(operation) = &mut *retained.lock().unwrap() {
            inside(operation);
        }
        Ok(())
    });
    observed(database, provider).await
}

/// What each kind of operation of `tx` fails with. Those that are invalid
/// besides show what is judged first.
async fn refusals(tx: &TxnContext, stored: &Node<Wallet>) -> [Error; 6] {
    [
        tx.find(Wire::query("Nothing")).await.unwrap_err(),
        tx.page(Wallet::all(), 0).await.unwrap_err(),
        tx.stream(Wallet::all())
            .page_size(0)
            .try_next()
            .await
            .unwrap_err(),
        tx.insert(Wire::object("Nothing")).await.unwrap_err(),
        tx.amend(stored.edit(|w| w.balance.set(7)))
            .await
            .unwrap_err(),
        tx.delete(stored).await.unwrap_err(),
    ]
}

/// A transaction that attempts each operation in the poll that finds it
/// resumed, and amends a wallet in one after it.
async fn refused_as_resumed(
    db: ScopedDatabase,
    [started, resume]: [Arc<Notify>; 2],
    refused: Arc<Mutex<Vec<Error>>>,
) -> Result<(), AppError> {
    db.transact(async move |tx| {
        let stored = tx.find(Wallet::filter(|w| w.id.eq(1))).one().await?;
        started.notify_one();
        resume.notified().await;
        let errors = refusals(tx, &stored).await;
        refused.lock().unwrap().extend(errors);
        yield_now().await;
        tx.amend(stored.edit(|w| w.balance.set(8))).await?;
        Ok(())
    })
    .await
}

type Transacting = Pin<Box<dyn Future<Output = Result<(), AppError>> + Send>>;

#[tokio::test(flavor = "multi_thread")]
async fn a_transaction_resumed_in_a_handler_begins_no_operation_and_stays_usable() {
    let database = database().await;
    let retained = Retained::<Transacting>::default();
    let db = resuming(&database, &retained, |transaction| {
        let mut context = Context::from_waker(Waker::noop());
        assert!(transaction.as_mut().poll(&mut context).is_pending());
    })
    .await;
    let (started, resume) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    let refused = Arc::default();
    let mut transaction: Transacting = Box::pin(refused_as_resumed(
        db.clone(),
        [Arc::clone(&started), Arc::clone(&resume)],
        Arc::clone(&refused),
    ));
    tokio::select! {
        _ = &mut transaction => unreachable!("the transaction waits to be resumed"),
        () = started.notified() => {}
    }
    *retained.lock().unwrap() = Some(transaction);
    resume.notify_one();
    db.find(Wallet::all()).await.unwrap();
    let transaction = retained.lock().unwrap().take().unwrap();
    transaction.await.unwrap();
    let ada = db.find(Wallet::filter(|w| w.id.eq(1))).one().await.unwrap();
    assert_eq!(ada.balance, 8);
    assert_eq!(db.find(Wallet::all()).await.unwrap().len(), 2);
    let refused = refused.lock().unwrap();
    assert_eq!(
        refused.iter().map(Error::code).collect::<Vec<_>>(),
        ["lifecycle-reentered"; 6]
    );
    assert!(refused.iter().all(|error| error.edition().is_some()));
}

/// What `next` answers for `stream` inside a handler of the scope the stream
/// reads, once `before` has run outside one, and what it answers next.
async fn resumed_in_a_handler<S: Send + 'static>(
    open: impl Fn(&ScopedDatabase) -> S,
    before: impl AsyncFn(&TestDatabase, &mut S),
    next: impl Fn(&mut S) -> Option<Error> + Clone + Send + Sync + 'static,
) {
    let database = database().await;
    let retained = Retained::<S>::default();
    let answers = Arc::new(Mutex::new(Vec::new()));
    let answered = Arc::clone(&answers);
    let db = resuming(&database, &retained, move |stream| {
        answered
            .lock()
            .unwrap()
            .extend([next(stream), next(stream)]);
    })
    .await;
    let mut stream = open(&db);
    before(&database, &mut stream).await;
    *retained.lock().unwrap() = Some(stream);
    db.find(Wallet::all()).await.unwrap();
    let answers = answers.lock().unwrap();
    let [Some(refused), None] = &answers[..] else {
        panic!("the stream refuses once and ends: {answers:?}");
    };
    assert_eq!(refused.code(), "lifecycle-reentered");
    assert!(refused.edition().is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stream_resumed_in_a_handler_hands_out_no_root_it_had_read() {
    let ordinary = |db: &ScopedDatabase| db.stream(Wallet::all());
    let checked = |db: &ScopedDatabase| db.stream(Wallet::all()).checked();
    resumed_in_a_handler(
        ordinary,
        async |_, stream| drop(stream.try_next().await.unwrap().unwrap()),
        |stream| at_once(stream.try_next()).err(),
    )
    .await;
    resumed_in_a_handler(
        ordinary,
        async |_, stream| drop(stream.next().await.unwrap().unwrap()),
        |stream| at_once(stream.next()).and_then(Result::err),
    )
    .await;
    resumed_in_a_handler(
        checked,
        async |_, stream| drop(stream.try_next().await.unwrap().unwrap()),
        |stream| at_once(stream.try_next()).err(),
    )
    .await;
    resumed_in_a_handler(
        checked,
        async |_, stream| drop(stream.next().await.unwrap().unwrap()),
        |stream| at_once(stream.next()).and_then(Result::err),
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stream_resumed_in_a_handler_goes_on_with_no_page_it_was_reading() {
    let paused = async |database: &TestDatabase, stream: &mut SnapshotStream<'static, Reading>| {
        database.query("begin; lock table px.reading").await;
        let mut next = pin!(stream.next());
        let first = poll_fn(|context| Poll::Ready(next.as_mut().poll(context))).await;
        assert!(first.is_pending());
    };
    let open = |db: &ScopedDatabase| db.stream(Reading::all());
    resumed_in_a_handler(open, paused, |stream| at_once(stream.try_next()).err()).await;
    resumed_in_a_handler(open, paused, |stream| {
        at_once(stream.next()).and_then(Result::err)
    })
    .await;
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

#[tokio::test(flavor = "multi_thread")]
async fn a_transaction_reports_its_reads_and_flushes_beside_each_other() {
    let database = database().await;
    let (recorder, db) = recorded(&database).await;
    db.transact(async |tx| {
        let ada = tx.find(Wallet::filter(|w| w.id.eq(1))).one().await?;
        tx.amend(ada.edit(|w| w.balance.set(7))).await?;
        tx.find(Wire::query("Wallet")).await?;
        tx.delete(&tx.find(Wallet::filter(|w| w.id.eq(2))).one().await?)
            .await
    })
    .await
    .unwrap();
    assert_eq!(recorder.transcript()[..4], BEGUN);
    assert_eq!(
        recorder.transcript()[4..],
        [
            "readStarted 4<2",
            "databaseCallStarted 5<4",
            "databaseCallFinished 5<4 readCompleted",
            "readFinished 4<2 completed",
            "flushStarted 6<2",
            "databaseCallStarted 7<6",
            "databaseCallFinished 7<6 writeCompleted",
            "flushFinished 6<2 completed",
            "readStarted 8<2",
            "databaseCallStarted 9<8",
            "databaseCallFinished 9<8 readCompleted",
            "readFinished 8<2 completed",
            "readStarted 10<2",
            "databaseCallStarted 11<10",
            "databaseCallFinished 11<10 readCompleted",
            "readFinished 10<2 completed",
            "flushStarted 12<2",
            "databaseCallStarted 13<12",
            "databaseCallFinished 13<12 writeCompleted",
            "flushFinished 12<2 completed",
            "releaseStarted 14<2",
            "releaseFinished 14<2",
            "transactionAttemptFinished 2<1 committed",
            "transactionInvocationFinished 1 committed",
        ]
    );
    let events = recorder.events();
    let named = |name| {
        let named: Vec<_> = events
            .iter()
            .filter_map(|event| event.field(name))
            .collect();
        named
    };
    assert_eq!(named("purpose"), ["typed", "wire", "typed"]);
    assert_eq!(named("trigger"), ["read-dependency", "pre-commit"]);
    assert_eq!(named("cleanup"), ["Returned"]);
    let kinds: Vec<_> = recorder.roots().iter().map(RootExecution::kind).collect();
    assert_eq!(kinds, [RootExecutionKind::TransactionInvocation]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_caller_s_refusal_rolls_back_and_is_told_by_its_type_alone() {
    let database = database().await;
    let (recorder, db) = recorded(&database).await;
    db.read_only(async |_| Err::<(), _>(AppError::Declined))
        .await
        .unwrap_err();
    let events = recorder.events();
    assert_eq!(events[0].field("accessMode"), Some("ReadOnly"));
    let attempt = &events[events.len() - 2];
    assert_eq!(
        attempt.to_string(),
        "transactionAttemptFinished 2<1 rolledBack"
    );
    assert_eq!(attempt.field("phase"), Some("callback"));
    assert_eq!(
        attempt.field("type"),
        Some(std::any::type_name::<AppError>())
    );
    assert_eq!(attempt.field("message"), Some("<unavailable>"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_commit_the_database_refuses_is_the_attempt_s_own_failure() {
    let database = database().await;
    database
        .query(
            "alter table px.wallet add constraint wallet_owner unique (owner) \
             deferrable initially deferred",
        )
        .await;
    let (recorder, db) = recorded(&database).await;
    let error = db
        .transact(async |tx| {
            let ada = tx.find(Wallet::filter(|w| w.id.eq(1))).one().await?;
            tx.amend(ada.edit(|w| w.owner.set("grace"))).await
        })
        .await
        .unwrap_err();
    let events = recorder.events();
    let attempt = &events[events.len() - 2];
    assert_eq!(
        attempt.to_string(),
        "transactionAttemptFinished 2<1 rolledBack"
    );
    assert_eq!(
        [attempt.field("phase"), attempt.field("code")],
        [Some("commit"), Some(error.code())]
    );
    assert_eq!(
        last(&recorder).to_string(),
        "transactionInvocationFinished 1 failed caused by 2"
    );
}
