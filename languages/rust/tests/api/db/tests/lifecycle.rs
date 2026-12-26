mod common;

use std::collections::BTreeSet;
use std::error::Error as _;
use std::future::{Future, IntoFuture as _, poll_fn};
use std::pin::{Pin, pin};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use common::{
    AppError, Order, OrderFields, Reading, TestDatabase, Wallet, adapter, app_failure, binding,
    database, drained, drained_checked, eventually, failure, model, order_database, order_model,
};
use futures_util::StreamExt as _;
use parallax::prelude::*;
use parallax::{
    BoxError, Database, Error, ErrorKind, ExecutionEvent, LifecycleHandler, LifecycleProvider,
    Node, ReleaseDisposition, RootExecution, RootExecutionKind, ScopedDatabase, SnapshotStream,
    TxnContext, Wire,
};
use parallax_lifecycle_recorder::{EventField, LifecycleRecorder, RecordedEvent};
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
    assert_eq!(events[0].text(EventField::Purpose), Some("typed"));
    assert_eq!(events[0].text(EventField::Target), Some("Wallet"));
    assert_eq!(events[2].text(EventField::Route), Some("writer"));
    let sql = events[3].statement.as_ref().unwrap().sql();
    assert!(
        sql.starts_with("select") && sql.contains("px.wallet"),
        "{sql}"
    );
    assert_eq!(events[4].count(EventField::ReturnedRows), Some(1));
    assert_eq!(
        events[6].cleanup(),
        Some((ReleaseDisposition::Returned, &[][..]))
    );
    assert!(events[2].duration(EventField::Duration) > Some(Duration::ZERO));
    assert!(events[4].duration(EventField::Duration) > Some(Duration::ZERO));
    assert!(
        events[6].duration(EventField::HoldDuration) > events[4].duration(EventField::Duration)
    );

    db.find(Wire::query("Wallet")).await.unwrap();
    let wire = &recorder.events()[8..];
    assert_eq!(wire[0].text(EventField::Purpose), Some("wire"));
    assert_eq!(wire[4].count(EventField::ReturnedRows), Some(2));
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
    assert_eq!(finished.text(EventField::Code), Some("no-result-found"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_statement_reports_what_the_database_said() {
    let database = database().await;
    let (recorder, db) = recorded(&database).await;
    database.query("drop table px.wallet").await;
    let error = db.find(Wallet::all()).await.unwrap_err();
    let events = recorder.events();
    assert_eq!(events[4].to_string(), "databaseCallFinished 3<1 failed");
    assert_eq!(events[4].text(EventField::NativeCode), Some("42P01"));
    assert_eq!(events[4].text(EventField::Code), Some(error.code()));
    assert!(
        events[4]
            .text(EventField::CauseChain)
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
    assert_eq!(finished.text(EventField::Code), Some(error.code()));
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

/// A scope whose handlers each do `inside` to what `retained` holds, once, and
/// a recorder of what they receive.
async fn resuming<T: Send + 'static>(
    database: &TestDatabase,
    retained: &Retained<T>,
    inside: impl Fn(&mut T) + Clone + Send + Sync + 'static,
) -> (LifecycleRecorder, ScopedDatabase) {
    let retained = Arc::clone(retained);
    let provider = OnStart(move || {
        if let Some(operation) = &mut *retained.lock().unwrap() {
            inside(operation);
        }
        Ok(())
    });
    let recorder = LifecycleRecorder::default();
    let db = Database::connect(adapter(database), model(), binding())
        .add_lifecycle_provider(provider)
        .add_lifecycle_provider(recorder.clone())
        .await
        .unwrap()
        .using_database_login();
    (recorder, db)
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
    let (_, db) = resuming(&database, &retained, |transaction| {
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

/// How a stream ends that `next` resumes inside a handler of the scope it
/// reads, once `before` has run outside one: refused, then spent, and closed
/// early after the page `before` left it in, if any, has ended as `page`.
async fn resumed_in_a_handler<S: Send + 'static>(
    open: impl Fn(&ScopedDatabase) -> S,
    before: impl AsyncFn(&TestDatabase, &mut S),
    next: impl Fn(&mut S) -> Option<Error> + Clone + Send + Sync + 'static,
    page: &str,
) {
    let database = database().await;
    let retained = Retained::<S>::default();
    let answers = Arc::new(Mutex::new(Vec::new()));
    let answered = Arc::clone(&answers);
    let (recorder, db) = resuming(&database, &retained, move |stream| {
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
    let stream = &recorder.roots()[0];
    let events = recorder.events();
    let told: Vec<_> = events
        .iter()
        .filter(|event| event.execution_id == stream.id())
        .map(ToString::to_string)
        .collect();
    let [batch, ended] = told.last_chunk().unwrap();
    assert!(batch.starts_with(page), "{batch}");
    assert_eq!(ended, "streamFinished 1 closedEarly");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stream_resumed_in_a_handler_hands_out_no_root_it_had_read() {
    const HANDED_OUT: &str = "streamBatchFinished 2<1 completed";
    let ordinary = |db: &ScopedDatabase| db.stream(Wallet::all());
    let checked = |db: &ScopedDatabase| db.stream(Wallet::all()).checked();
    resumed_in_a_handler(
        ordinary,
        async |_, stream| drop(stream.try_next().await.unwrap().unwrap()),
        |stream| at_once(stream.try_next()).err(),
        HANDED_OUT,
    )
    .await;
    resumed_in_a_handler(
        ordinary,
        async |_, stream| drop(stream.next().await.unwrap().unwrap()),
        |stream| at_once(stream.next()).and_then(Result::err),
        HANDED_OUT,
    )
    .await;
    resumed_in_a_handler(
        checked,
        async |_, stream| drop(stream.try_next().await.unwrap().unwrap()),
        |stream| at_once(stream.try_next()).err(),
        HANDED_OUT,
    )
    .await;
    resumed_in_a_handler(
        checked,
        async |_, stream| drop(stream.next().await.unwrap().unwrap()),
        |stream| at_once(stream.next()).and_then(Result::err),
        HANDED_OUT,
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stream_resumed_in_a_handler_goes_on_with_no_page_it_was_reading() {
    const CUT_OFF: &str = "streamBatchFinished 2<1 failed";
    let paused = async |database: &TestDatabase, stream: &mut SnapshotStream<'static, Reading>| {
        database.query("begin; lock table px.reading").await;
        let mut next = pin!(stream.next());
        let first = poll_fn(|context| Poll::Ready(next.as_mut().poll(context))).await;
        assert!(first.is_pending());
    };
    let open = |db: &ScopedDatabase| db.stream(Reading::all());
    resumed_in_a_handler(
        open,
        paused,
        |stream| at_once(stream.try_next()).err(),
        CUT_OFF,
    )
    .await;
    resumed_in_a_handler(
        open,
        paused,
        |stream| at_once(stream.next()).and_then(Result::err),
        CUT_OFF,
    )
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
    let carried = |field| {
        let carried: Vec<_> = events
            .iter()
            .filter_map(|event| event.text(field))
            .collect();
        carried
    };
    assert_eq!(carried(EventField::Purpose), ["typed", "wire", "typed"]);
    assert_eq!(
        carried(EventField::Trigger),
        ["read-dependency", "pre-commit"]
    );
    let released: Vec<_> = events.iter().filter_map(RecordedEvent::cleanup).collect();
    assert_eq!(released, [(ReleaseDisposition::Returned, &[][..])]);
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
    assert_eq!(events[0].text(EventField::AccessMode), Some("read-only"));
    let attempt = &events[events.len() - 2];
    assert_eq!(
        attempt.to_string(),
        "transactionAttemptFinished 2<1 rolledBack"
    );
    assert_eq!(attempt.text(EventField::Phase), Some("callback"));
    assert_eq!(
        attempt.text(EventField::Type),
        Some(std::any::type_name::<AppError>())
    );
    assert_eq!(attempt.text(EventField::Message), Some("<unavailable>"));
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
        [
            attempt.text(EventField::Phase),
            attempt.text(EventField::Code)
        ],
        [Some("commit"), Some(error.code())]
    );
    assert_eq!(
        last(&recorder).to_string(),
        "transactionInvocationFinished 1 failed caused by 2"
    );
}

/// The events of the page of one statement that is the activity `batch` of a
/// standalone stream.
fn streamed_page(batch: u64) -> [String; 8] {
    let [acquisition, call, release] = [1, 2, 3].map(|after| batch + after);
    [
        format!("streamBatchStarted {batch}<1"),
        format!("acquisitionStarted {acquisition}<{batch}"),
        format!("acquisitionFinished {acquisition}<{batch} acquired"),
        format!("databaseCallStarted {call}<{batch}"),
        format!("databaseCallFinished {call}<{batch} readCompleted"),
        format!("releaseStarted {release}<{batch}"),
        format!("releaseFinished {release}<{batch}"),
        format!("streamBatchFinished {batch}<1 completed"),
    ]
}

#[tokio::test(flavor = "multi_thread")]
async fn typed_and_wire_streams_open_at_their_first_poll_and_report_each_page() {
    let database = database().await;
    let (recorder, db) = recorded(&database).await;
    let mut wallets = db.stream(Wallet::all()).page_size(1);
    assert_eq!(recorder.roots(), []);
    let (delivered, ended) = drained(&mut wallets).await;
    assert_eq!((delivered.len(), ended.is_none()), (2, true));
    let transcript = recorder.transcript();
    assert_eq!(transcript[0], "streamStarted 1");
    assert_eq!(transcript[1..9], streamed_page(2));
    assert_eq!(transcript[9..17], streamed_page(6));
    assert_eq!(transcript[17..], ["streamFinished 1 exhausted"]);
    let started = &recorder.events()[0];
    assert_eq!(
        [EventField::Target, EventField::Purpose].map(|field| started.text(field)),
        [Some("Wallet"), Some("typed")]
    );
    assert_eq!(started.count(EventField::BatchSize), Some(1));
    assert_eq!(
        started.text(EventField::Edition),
        wallets.edition().map(ToString::to_string).as_deref()
    );
    drop(wallets);
    assert_eq!(recorder.events().len(), 18);

    drained(&mut db.stream(Wire::query("Wallet"))).await;
    let wire = &recorder.events()[18];
    assert_eq!(wire.text(EventField::Purpose), Some("wire"));
    assert_eq!(wire.count(EventField::BatchSize), Some(1024));
    let kinds: Vec<_> = recorder.roots().iter().map(RootExecution::kind).collect();
    assert_eq!(kinds, [RootExecutionKind::Stream; 2]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stream_refused_before_its_first_page_is_no_root() {
    let database = database().await;
    let (recorder, db) = recorded(&database).await;
    failure(db.stream(Wire::query("Nothing")).try_next().await);
    failure(db.stream(Wallet::all()).page_size(0).try_next().await);
    assert_eq!(recorder.roots(), []);

    db.transact(async |tx| {
        let mut stream = tx.stream(Wallet::all()).page_size(0);
        let refused = stream.try_next().await.unwrap_err();
        assert_eq!(refused.edition(), stream.edition());
        assert!(refused.edition().is_some());
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    let transcript = recorder.transcript();
    assert_eq!(transcript[..4], BEGUN);
    assert_eq!(transcript[4], "releaseStarted 4<2");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_reports_a_statement_for_its_roots_and_one_for_what_they_include() {
    let database = order_database().await;
    let recorder = LifecycleRecorder::default();
    let db = Database::connect(adapter(&database), order_model(), binding())
        .add_lifecycle_provider(recorder.clone())
        .await
        .unwrap()
        .using_database_login();
    let mut orders = db
        .stream(Order::filter(|o| o.id.le(4)).include(OrderFields::items))
        .page_size(3);
    let (delivered, ended) = drained(&mut orders).await;
    assert_eq!((delivered.len(), ended.is_none()), (4, true));
    let page = |batch: u64| {
        let [acquisition, roots, included, release] = [1, 2, 3, 4].map(|after| batch + after);
        [
            format!("streamBatchStarted {batch}<1"),
            format!("acquisitionStarted {acquisition}<{batch}"),
            format!("acquisitionFinished {acquisition}<{batch} acquired"),
            format!("databaseCallStarted {roots}<{batch}"),
            format!("databaseCallFinished {roots}<{batch} readCompleted"),
            format!("databaseCallStarted {included}<{batch}"),
            format!("databaseCallFinished {included}<{batch} readCompleted"),
            format!("releaseStarted {release}<{batch}"),
            format!("releaseFinished {release}<{batch}"),
            format!("streamBatchFinished {batch}<1 completed"),
        ]
    };
    let transcript = recorder.transcript();
    assert_eq!(transcript[1..11], page(2));
    assert_eq!(transcript[11..21], page(7));
    assert_eq!(transcript[21..], ["streamFinished 1 exhausted"]);
    let events = recorder.events();
    assert_eq!(events[2].text(EventField::Policy), Some("writer-only"));
    let returned: Vec<_> = events
        .iter()
        .filter_map(|event| event.count(EventField::ReturnedRows))
        .collect();
    assert_eq!(returned, [4, 4, 1, 0]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_with_no_root_is_a_completed_batch() {
    let database = database().await;
    let (recorder, db) = recorded(&database).await;
    let (delivered, ended) = drained(&mut db.stream(Wallet::filter(|w| w.id.eq(9)))).await;
    assert_eq!((delivered.len(), ended.is_none()), (0, true));
    let transcript = recorder.transcript();
    assert_eq!(transcript[1..9], streamed_page(2));
    assert_eq!(transcript[9..], ["streamFinished 1 exhausted"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stream_let_go_after_a_root_is_closed_early_whether_or_not_a_page_is_left() {
    let database = database().await;
    for (page_size, taken) in [(1, 1), (2, 2)] {
        let (recorder, db) = recorded(&database).await;
        let mut wallets = db.stream(Wallet::all()).page_size(page_size);
        for _ in 0..taken {
            assert!(wallets.try_next().await.unwrap().is_some());
        }
        assert_eq!(recorder.transcript()[1..], streamed_page(2));
        drop(wallets);
        assert_eq!(recorder.transcript()[9..], ["streamFinished 1 closedEarly"]);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn each_page_of_a_transaction_s_stream_follows_a_flush_beside_the_stream() {
    let database = database().await;
    let (recorder, db) = recorded(&database).await;
    db.transact(async |tx| {
        let ada = tx.find(Wallet::filter(|w| w.id.eq(1))).one().await?;
        let grace = tx.find(Wallet::filter(|w| w.id.eq(2))).one().await?;
        let mut wallets = tx.stream(Wallet::all()).page_size(1);
        for wallet in [ada, grace] {
            tx.amend(wallet.edit(|w| w.balance.set(7))).await?;
            assert_eq!(wallets.try_next().await?.unwrap().balance, 7);
        }
        assert!(wallets.try_next().await?.is_none());
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    let flushed_page = |flush: u64| {
        let [write, batch, read] = [1, 2, 3].map(|after| flush + after);
        [
            format!("flushStarted {flush}<2"),
            format!("databaseCallStarted {write}<{flush}"),
            format!("databaseCallFinished {write}<{flush} writeCompleted"),
            format!("flushFinished {flush}<2 completed"),
            format!("streamBatchStarted {batch}<8"),
            format!("databaseCallStarted {read}<{batch}"),
            format!("databaseCallFinished {read}<{batch} readCompleted"),
            format!("streamBatchFinished {batch}<8 completed"),
        ]
    };
    let transcript = recorder.transcript();
    assert_eq!(transcript[..4], BEGUN);
    assert_eq!(transcript[12], "streamStarted 8<2");
    assert_eq!(transcript[13..21], flushed_page(9));
    assert_eq!(transcript[21..29], flushed_page(13));
    assert_eq!(
        transcript[29..],
        [
            "streamFinished 8<2 exhausted",
            "releaseStarted 17<2",
            "releaseFinished 17<2",
            "transactionAttemptFinished 2<1 committed",
            "transactionInvocationFinished 1 committed",
        ]
    );
    let started = &recorder.events()[12];
    assert_eq!(
        [EventField::Target, EventField::Purpose, EventField::Edition]
            .map(|field| started.text(field)),
        [Some("Wallet"), Some("typed"), None]
    );
    assert_eq!(started.count(EventField::BatchSize), Some(1));
    assert_eq!(recorder.roots().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_root_that_cannot_be_published_fails_its_stream_once_the_page_completed() {
    let database = database().await;
    let (recorder, db) = recorded(&database).await;
    common::store_null(&database, "wallet", "owner", 2).await;
    let mut wallets = db.stream(Wallet::all());
    assert!(wallets.try_next().await.unwrap().is_some());
    let error = wallets.try_next().await.unwrap_err();
    assert_eq!(recorder.transcript()[1..9], streamed_page(2));
    let ended = last(&recorder);
    assert_eq!(ended.to_string(), "streamFinished 1 failed");
    assert_eq!(ended.text(EventField::Code), Some(error.code()));

    let (roots, ended) = drained_checked(&mut db.stream(Wallet::all()).checked()).await;
    assert_eq!((roots.len(), ended.is_none()), (2, true));
    assert_eq!(last(&recorder).to_string(), "streamFinished 1 exhausted");

    let error = db
        .transact(async |tx| {
            let (_, ended) = drained(&mut tx.stream(Wallet::all())).await;
            Err::<(), AppError>(ended.unwrap().into())
        })
        .await;
    assert_eq!(app_failure(error).0, ErrorKind::InvalidData);
    let transcript = recorder.transcript();
    assert!(transcript.contains(&"streamFinished 4<2 failed".to_owned()));
    assert_eq!(
        transcript[transcript.len() - 2],
        "transactionAttemptFinished 2<1 rolledBack caused by 4"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stream_that_cannot_go_past_a_page_fails_once_its_roots_are_handed_out() {
    let database = database().await;
    let (recorder, db) = recorded(&database).await;
    database
        .query(
            "alter table px.wallet drop constraint wallet_pkey; \
             insert into px.wallet (id, owner, balance) values (2, 'joan', 1)",
        )
        .await;
    let mut wallets = db.stream(Wallet::all());
    assert_eq!(wallets.try_next().await.unwrap().unwrap().id, 1);
    assert_eq!(recorder.transcript()[1..], streamed_page(2));
    let error = wallets.try_next().await.unwrap_err();
    let ended = last(&recorder);
    assert_eq!(ended.to_string(), "streamFinished 1 failed");
    assert_eq!(ended.text(EventField::Code), Some(error.code()));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_the_database_refuses_fails_and_the_stream_with_it() {
    let database = database().await;
    let (recorder, db) = recorded(&database).await;
    let mut wallets = db.stream(Wallet::all()).page_size(1);
    assert!(wallets.try_next().await.unwrap().is_some());
    database.query("drop table px.wallet").await;
    let error = wallets.try_next().await.unwrap_err();
    let events = recorder.events();
    let [.., batch, stream] = &events[..] else {
        unreachable!("a stream reports more than two events");
    };
    assert_eq!(
        batch.to_string(),
        "streamBatchFinished 6<1 failed caused by 8"
    );
    assert_eq!(stream.to_string(), "streamFinished 1 failed caused by 6");
    for ended in [batch, stream] {
        assert_eq!(ended.text(EventField::Code), Some(error.code()));
    }
}

/// Runs `next` until it waits on a lock the control session holds on the
/// wallets, then drops it.
async fn dropped_in_its_statement(recorder: &LifecycleRecorder, next: impl Future) {
    let statement = || async {
        let events = recorder.events();
        events
            .last()
            .is_some_and(|event| event.transition == "databaseCallStarted")
    };
    tokio::select! {
        _ = next => unreachable!("the page waits on a lock"),
        () = eventually("the page's statement", statement) => {}
    }
}

const PAGE_CUT_OFF: [&str; 5] = [
    "databaseCallFinished 4<2 failed",
    "releaseStarted 5<2",
    "releaseFinished 5<2",
    "streamBatchFinished 2<1 failed caused by 4",
    "streamFinished 1 closedEarly",
];

#[tokio::test(flavor = "multi_thread")]
async fn a_dropped_try_next_ends_its_page_and_stream_at_once() {
    let database = database().await;
    let (recorder, db) = recorded(&database).await;
    database.query("begin; lock table px.wallet").await;
    let mut wallets = db.stream(Wallet::all());
    dropped_in_its_statement(&recorder, wallets.try_next()).await;
    assert_eq!(recorder.transcript()[5..], PAGE_CUT_OFF);
    let abandoned = wallets.try_next().await.unwrap_err();
    assert_eq!(abandoned.code(), "stream-abandoned");
    let events = recorder.events();
    assert_eq!(events.len(), 10);
    assert_eq!(events[8].text(EventField::Code), Some("stream-abandoned"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dropped_poll_leaves_its_page_open_until_the_stream_goes_on_or_is_dropped() {
    let database = database().await;
    let (recorder, db) = recorded(&database).await;
    database.query("begin; lock table px.wallet").await;
    let mut resumed = db.stream(Wallet::all());
    dropped_in_its_statement(&recorder, resumed.next()).await;
    assert_eq!(recorder.events().len(), 5);
    database.query("rollback").await;
    assert_eq!(resumed.next().await.unwrap().unwrap().id, 1);
    assert_eq!(recorder.transcript()[1..], streamed_page(2));
    drop(resumed);

    database.query("begin; lock table px.wallet").await;
    let mut dropped = db.stream(Wallet::all());
    dropped_in_its_statement(&recorder, dropped.next()).await;
    assert_eq!(recorder.events().len(), 15);
    drop(dropped);
    assert_eq!(recorder.transcript()[15..], PAGE_CUT_OFF);
}

#[tokio::test(flavor = "multi_thread")]
async fn every_transition_of_the_nine_activities_reaches_a_handler() {
    let database = database().await;
    let (recorder, db) = recorded(&database).await;
    drained(&mut db.stream(Wallet::all())).await;
    db.transact(async |tx| {
        let ada = tx.find(Wallet::filter(|w| w.id.eq(1))).one().await?;
        tx.amend(ada.edit(|w| w.balance.set(7))).await
    })
    .await
    .unwrap();
    let events = recorder.events();
    let received: BTreeSet<_> = events.iter().map(|event| event.transition).collect();
    let activities = [
        "acquisition",
        "databaseCall",
        "flush",
        "read",
        "release",
        "stream",
        "streamBatch",
        "transactionAttempt",
        "transactionInvocation",
    ];
    let transitions = activities.map(|name| [format!("{name}Finished"), format!("{name}Started")]);
    assert_eq!(
        received.into_iter().collect::<Vec<_>>(),
        BTreeSet::from_iter(transitions.as_flattened())
            .into_iter()
            .collect::<Vec<_>>()
    );
}
