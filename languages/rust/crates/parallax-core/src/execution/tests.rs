use std::num::NonZeroUsize;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

use super::{DatabaseRuntime, ModelSelection, ServingModel, open_port};
use crate::database_binding::{DatabaseBinding, DatabaseLocation};
use crate::dialect::Dialect;
use crate::error::Error;
use crate::execution_lifecycle::{BoxError, LifecycleHandler, LifecycleProvider, RootExecution};
use crate::form_model;
use crate::model::{AttributeDeclaration, EntityDeclaration, EntityIdentity, PrimaryKeyGeneration};
use crate::port::{
    CellError, CleanupCode, CleanupOccasion, ConnectionAcquisitionError,
    ConnectionAcquisitionReason, ConnectionReleaseDisposition, ConnectionReleaseOutcome,
    DatabaseAdapter, DatabasePort, DatabaseStartupError, DatabaseStartupPhase, PortError,
    PortFuture, ResourceReport, ResourceReportSink, Route, RouteFailure,
};
use crate::value::NeutralType;

/// An adapter speaking `dialect` that records whether it was opened, and
/// opens nothing.
struct Recorded {
    dialect: &'static Dialect,
    opened: AtomicBool,
}

impl DatabaseAdapter for Recorded {
    fn dialect(&self) -> &'static Dialect {
        self.dialect
    }

    fn open(
        &self,
        _: NonZeroUsize,
        _: ResourceReportSink,
    ) -> PortFuture<'_, Box<dyn DatabasePort>> {
        self.opened.store(true, Ordering::SeqCst);
        Box::pin(async {
            Err(PortError::Acquisition(ConnectionAcquisitionError::new(
                ConnectionAcquisitionReason::Closed,
                None,
            )))
        })
    }
}

/// An adapter whose reader fails its proof with a cell error, on a connection
/// released as `0` says.
struct Unready(ConnectionReleaseOutcome);

impl DatabaseAdapter for Unready {
    fn dialect(&self) -> &'static Dialect {
        &Dialect::POSTGRES
    }

    fn open(
        &self,
        _: NonZeroUsize,
        _: ResourceReportSink,
    ) -> PortFuture<'_, Box<dyn DatabasePort>> {
        let failure = RouteFailure {
            error: PortError::Cell(CellError::new(0, NeutralType::Int64, "scripted")),
            release: Some(self.0.clone()),
            lost_unused: false,
        };
        Box::pin(async move {
            Err(PortError::Startup(DatabaseStartupError::new(
                Route::Reader,
                DatabaseStartupPhase::Probe,
                failure,
            )))
        })
    }
}

#[test]
fn a_failed_proof_s_release_is_reported_once_and_stays_on_its_failure() {
    let reports = Arc::new(Mutex::new(Vec::new()));
    let sink = {
        let reports = Arc::clone(&reports);
        ResourceReportSink::new(move |report| reports.lock().unwrap().push(*report))
    };
    let release = ConnectionReleaseOutcome::invalidated(CleanupCode::Suspect.into());
    let adapter = Unready(release);
    let opening = pin!(open_port(&adapter, NonZeroUsize::MIN, sink));
    let Poll::Ready(Err(PortError::Startup(unready))) =
        opening.poll(&mut Context::from_waker(Waker::noop()))
    else {
        panic!("the adapter fails its readiness at once");
    };
    assert_eq!(
        unready.release().map(ConnectionReleaseOutcome::disposition),
        Some(ConnectionReleaseDisposition::Invalidated)
    );
    assert_eq!(
        *reports.lock().unwrap(),
        [ResourceReport::Cleanup {
            occasion: CleanupOccasion::Startup,
            code: CleanupCode::Suspect,
        }]
    );
}

/// A provider that keeps the resource reports it is given.
#[derive(Clone, Default)]
struct Reported(Arc<Mutex<Vec<ResourceReport>>>);

impl LifecycleProvider for Reported {
    fn open(&self, _: &RootExecution) -> Result<Option<Box<dyn LifecycleHandler>>, BoxError> {
        unreachable!("opening a root runs no operation")
    }

    fn report_resource(&self, report: &ResourceReport) {
        self.0.lock().unwrap().push(*report);
    }
}

#[test]
fn every_provider_hears_what_releasing_a_connection_met_before_the_root_opened() {
    let adapter = Unready(ConnectionReleaseOutcome::invalidated(
        CleanupCode::Suspect.into(),
    ));
    let providers = [Reported::default(), Reported::default()];
    let selection = wallet_selection(&Dialect::POSTGRES, "wallet", "a");
    let opening = pin!(DatabaseRuntime::open(
        &adapter,
        Arc::new(ServingModel::new(selection)),
        1,
        Box::new(crate::value::Timestamp::now),
        providers
            .iter()
            .map(|provider| Box::new(provider.clone()) as Box<dyn LifecycleProvider>)
            .collect(),
    ));
    let opened = opening.poll(&mut Context::from_waker(Waker::noop()));
    assert!(matches!(opened, Poll::Ready(Err(_))));
    for provider in providers {
        assert_eq!(
            *provider.0.lock().unwrap(),
            [ResourceReport::Cleanup {
                occasion: CleanupOccasion::Startup,
                code: CleanupCode::Suspect,
            }]
        );
    }
}

/// What opening a root on `adapter` with `capacity` statements answers at
/// its first poll, serving a model placed for Postgres.
fn opened(adapter: &Recorded, capacity: usize) -> Result<DatabaseRuntime<()>, Error> {
    let selection = wallet_selection(&Dialect::POSTGRES, "wallet", "a");
    let opening = DatabaseRuntime::open(
        adapter,
        Arc::new(ServingModel::new(selection)),
        capacity,
        Box::new(crate::value::Timestamp::now),
        Vec::new(),
    );
    match pin!(opening).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(opened) => opened,
        Poll::Pending => unreachable!("the recorded adapter answers at once"),
    }
}

#[test]
fn a_binding_for_another_backend_is_refused_before_the_adapter_opens() {
    let adapter = Recorded {
        dialect: &Dialect::UNSPOKEN,
        opened: AtomicBool::new(false),
    };
    let refused = opened(&adapter, 1).unwrap_err();
    assert_eq!(
        (refused.kind(), refused.code(), refused.edition()),
        (
            crate::error::ErrorKind::Usage,
            "connect-backend-mismatch",
            None
        )
    );
    assert!(!adapter.opened.load(Ordering::SeqCst));
}

#[test]
fn a_statement_cache_of_no_statements_is_refused_before_the_backend_and_the_adapter() {
    let adapter = Recorded {
        dialect: &Dialect::UNSPOKEN,
        opened: AtomicBool::new(false),
    };
    let refused = opened(&adapter, 0).unwrap_err();
    assert_eq!(refused.code(), "statement-cache-capacity-invalid");
    assert!(!adapter.opened.load(Ordering::SeqCst));
    let speaking = Recorded {
        dialect: &Dialect::POSTGRES,
        opened: AtomicBool::new(false),
    };
    assert_eq!(
        opened(&speaking, 1).unwrap_err().code(),
        "connection-unavailable"
    );
    assert!(speaking.opened.load(Ordering::SeqCst));
}

/// A selection named `edition` of a model holding `Wallet` at the table
/// `table`, placed for `dialect` in the schema `px`.
fn wallet_selection(dialect: &'static Dialect, table: &str, edition: &str) -> ModelSelection<()> {
    let model = form_model(vec![
        EntityDeclaration::new(EntityIdentity::new(None, "Wallet"))
            .table(Some(table.to_owned()))
            .attributes([AttributeDeclaration::new("id", NeutralType::Int64, None)
                .primary_key(Some(PrimaryKeyGeneration::ApplicationAssigned))]),
    ])
    .unwrap();
    let binding = DatabaseBinding::new(
        dialect,
        "schema",
        Some(DatabaseLocation::new(vec!["px".to_owned()])),
        [],
        [],
        [],
    );
    ModelSelection::prepare(model, &binding, edition, ()).unwrap()
}

#[test]
fn a_candidate_for_another_backend_is_refused_before_its_breaking_changes_and_staleness() {
    let a = wallet_selection(&Dialect::POSTGRES, "wallet", "a");
    let serving = ServingModel::new(a.clone());
    let b = wallet_selection(&Dialect::POSTGRES, "wallet", "b");
    serving.publish(b, &a).unwrap();
    let elsewhere = wallet_selection(&Dialect::UNSPOKEN, "purse", "c");
    let refused = serving.publish(elsewhere, &a).unwrap_err();
    assert_eq!(
        (
            refused.kind(),
            refused.code(),
            refused.as_breaking_changes(),
            refused.as_publication_conflict(),
            refused.edition()
        ),
        (
            crate::error::ErrorKind::Usage,
            "publication-backend-mismatch",
            None,
            None,
            None
        )
    );
    assert_eq!(serving.current().edition(), "b");
}
