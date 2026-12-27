mod common;

use std::cell::Cell;
use std::error::Error as _;
use std::sync::{Arc, Mutex, Weak};

use common::{TestDatabase, Wallet, ada, binding, database, eventually, model};
use parallax::prelude::*;
use parallax::{
    BoxError, Connect, Database, ErrorKind, LifecycleHandler, LifecycleProvider, PoolMetricsSource,
    PoolObservation, PoolSample, RootExecution, TxnContext, TypedModel,
};
use parallax_postgres::PostgresAdapter;
use tokio::sync::Notify;

type Log = Arc<Mutex<Vec<String>>>;

/// How `source` names its pool, and what sampling it comes to.
fn described(source: &dyn PoolMetricsSource) -> String {
    let sample = match source.sample() {
        PoolSample::Available { readiness, .. } => readiness.name(),
        PoolSample::Unavailable(_) => "unavailable",
        PoolSample::Detached => "detached",
    };
    format!("{} {}: {sample}", source.route(), source.purpose().name())
}

/// What a provider does with the pool it is offered after `registers` others.
#[derive(Clone, Copy)]
enum Then {
    Declines,
    Fails,
    Panics,
}

/// A provider that keeps each source it is offered and says so in `log`, and
/// each registration that is let go too.
struct Observing {
    name: &'static str,
    log: Log,
    registers: usize,
    then: Then,
    kept: Mutex<Vec<Arc<dyn PoolMetricsSource>>>,
    alive: Arc<()>,
}

impl Observing {
    fn registering(registers: usize, then: Then, name: &'static str, log: &Log) -> Self {
        Self {
            name,
            log: Arc::clone(log),
            registers,
            then,
            kept: Mutex::default(),
            alive: Arc::default(),
        }
    }
}

impl LifecycleProvider for Observing {
    fn open(&self, _: &RootExecution) -> Result<Option<Box<dyn LifecycleHandler>>, BoxError> {
        Ok(None)
    }

    fn observe_pool(
        &self,
        source: Arc<dyn PoolMetricsSource>,
    ) -> Result<Option<PoolObservation>, BoxError> {
        let offered = format!("{} offered {}", self.name, described(source.as_ref()));
        self.log.lock().unwrap().push(offered);
        let mut kept = self.kept.lock().unwrap();
        kept.push(Arc::clone(&source));
        if kept.len() > self.registers {
            return match self.then {
                Then::Declines => Ok(None),
                Then::Fails => Err("the registry is gone".into()),
                Then::Panics => panic!("the registry is broken"),
            };
        }
        Ok(Some(PoolObservation::new(Registration {
            name: self.name,
            log: Arc::clone(&self.log),
            source,
            _unshared: Cell::new(()),
        })))
    }
}

/// An interest in one pool, which no two threads may share.
struct Registration {
    name: &'static str,
    log: Log,
    source: Arc<dyn PoolMetricsSource>,
    _unshared: Cell<()>,
}

impl Drop for Registration {
    fn drop(&mut self) {
        let dropped = format!("{} dropped {}", self.name, described(self.source.as_ref()));
        self.log.lock().unwrap().push(dropped);
    }
}

fn taken(log: &Log) -> Vec<String> {
    std::mem::take(&mut log.lock().unwrap())
}

/// The request opening a root with a reader, observed by two providers of which
/// the second registers one pool and `then` does as it says.
fn observed(
    database: &TestDatabase,
    log: &Log,
    then: Then,
) -> (Connect<PostgresAdapter, TypedModel>, [Weak<()>; 2]) {
    let providers = [
        Observing::registering(3, Then::Declines, "first", log),
        Observing::registering(1, then, "second", log),
    ];
    let alive = [0, 1].map(|index: usize| Arc::downgrade(&providers[index].alive));
    let adapter = PostgresAdapter::builder(database.endpoint())
        .reader(database.reader_endpoint())
        .build();
    let request = Database::connect(adapter, model(), binding());
    let request = providers
        .into_iter()
        .fold(request, Connect::add_lifecycle_provider);
    (request, alive)
}

/// Offers up to the one the second provider registers nothing for.
const OFFERED: [&str; 4] = [
    "first offered writer application: verified",
    "second offered writer application: verified",
    "first offered reader application: verified",
    "second offered reader application: verified",
];

/// The registrations made by then.
const DROPPED: [&str; 3] = [
    "first dropped writer application: detached",
    "second dropped writer application: detached",
    "first dropped reader application: detached",
];

#[tokio::test(flavor = "multi_thread")]
async fn each_pool_is_offered_as_the_root_opens_and_let_go_after_its_last_scope() {
    let database = database().await;
    let log = Log::default();
    let (request, providers) = observed(&database, &log, Then::Declines);
    assert_eq!(taken(&log), [""; 0]);
    let root = request.await.unwrap();
    let offered = taken(&log);
    assert_eq!(offered[..4], OFFERED);
    assert_eq!(
        offered[4..],
        [
            "first offered writer reservation: verified",
            "second offered writer reservation: verified",
        ]
    );

    let scope = root.clone().using_database_login();
    drop(root);
    let elsewhere = scope.clone();
    tokio::spawn(async move { elsewhere.find(Wallet::all()).await.map(drop) })
        .await
        .unwrap()
        .unwrap();
    assert_eq!(taken(&log), [""; 0]);
    drop(scope);
    let dropped = taken(&log);
    assert_eq!(dropped[..3], DROPPED);
    assert_eq!(dropped[3..], ["first dropped writer reservation: detached"]);
    eventually("the providers that keep sources being dropped", || async {
        providers
            .iter()
            .all(|provider| provider.strong_count() == 0)
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_transaction_in_flight_keeps_the_pools_of_a_root_nothing_else_holds() {
    let database = database().await;
    let log = Log::default();
    let (request, _) = observed(&database, &log, Then::Declines);
    let scope = request.await.unwrap().using_database_login();
    taken(&log);

    let (began, resume) = (Notify::new(), Notify::new());
    let transaction = async {
        let scope = scope;
        let insert = async |tx: &TxnContext| {
            began.notify_one();
            resume.notified().await;
            tx.insert(Wallet { id: 3, ..ada() }).await
        };
        scope.transact(insert).await
    };
    let meanwhile = async {
        began.notified().await;
        assert_eq!(taken(&log), [""; 0]);
        resume.notify_one();
    };
    tokio::join!(transaction, meanwhile).0.unwrap();
    let dropped = taken(&log);
    assert_eq!(dropped[..3], DROPPED);
    assert_eq!(dropped[3..], ["first dropped writer reservation: detached"]);
    let stored = database
        .query("select owner from px.wallet where id = 3")
        .await;
    assert_eq!(stored, [[Some("ada".to_owned())]]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_provider_that_fails_to_observe_a_pool_ends_the_opening_with_its_error() {
    let database = database().await;
    let log = Log::default();
    let (request, _) = observed(&database, &log, Then::Fails);
    let error = request.await.unwrap_err();
    assert_eq!(
        (error.kind(), error.code()),
        (ErrorKind::Usage, "lifecycle-provider-failed")
    );
    assert_eq!(error.source().unwrap().to_string(), "the registry is gone");
    let log = taken(&log);
    assert_eq!(log[..4], OFFERED);
    assert_eq!(log[4..], DROPPED);
    eventually("the sessions of the root closing", || async {
        database.sessions().await == 0
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_provider_that_panics_observing_a_pool_leaves_nothing_open() {
    let database = database().await;
    let log = Log::default();
    let (request, _) = observed(&database, &log, Then::Panics);
    let opening = tokio::spawn(request.into_future()).await;
    assert!(opening.unwrap_err().is_panic());
    let log = taken(&log);
    assert_eq!(log[..4], OFFERED);
    assert_eq!(log[4..], DROPPED);
    eventually("the sessions of the root closing", || async {
        database.sessions().await == 0
    })
    .await;
}
