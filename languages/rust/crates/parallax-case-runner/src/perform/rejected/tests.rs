use std::num::NonZeroUsize;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use parallax::{Database, ServingModel};
use parallax_core::{
    AcquisitionError, AcquisitionFuture, AcquisitionReason, ConnectionSource, DatabaseAdapter,
    DatabaseAuthorization, DatabasePort, DeclaredRoutes, Dialect, PoolMetricsSource,
    PortConnection, PortError, PortFuture, ReadPolicy, ResourceReportSink, RouteFailure, TaskId,
    TxnOpening, acquire_routed,
};

use super::{Failure, run};
use crate::api_calls::ApiCalls;
use crate::case::Case;
use crate::set_up::{PreparedModel, SetUpCase};

/// A database that opens and then grants no connection.
#[derive(Clone)]
struct Unreachable;

impl Unreachable {
    fn unavailable() -> PortError {
        PortError::Acquisition(AcquisitionError::new(AcquisitionReason::Unavailable, None))
    }
}

impl DatabaseAdapter for Unreachable {
    fn dialect(&self) -> &'static Dialect {
        &Dialect::POSTGRES
    }

    fn open(
        &self,
        _: NonZeroUsize,
        _: ResourceReportSink,
    ) -> PortFuture<'_, Box<dyn DatabasePort>> {
        Box::pin(async { Ok(Box::new(Self) as Box<dyn DatabasePort>) })
    }
}

impl DatabasePort for Unreachable {
    fn dialect(&self) -> &'static Dialect {
        &Dialect::POSTGRES
    }

    fn declared_routes(&self) -> DeclaredRoutes {
        DeclaredRoutes { reader: None }
    }

    fn pool_metrics_sources(&self) -> Vec<Arc<dyn PoolMetricsSource>> {
        Vec::new()
    }

    fn login_identity(&self) -> Arc<str> {
        "unreachable".into()
    }

    fn login_source(&self) -> Arc<dyn ConnectionSource> {
        Arc::new(Self)
    }

    fn principal_source(
        &self,
        _: DatabaseAuthorization,
    ) -> Result<Arc<dyn ConnectionSource>, PortError> {
        Ok(self.login_source())
    }

    fn acquire_for_reservation(&self) -> PortFuture<'_, Box<dyn PortConnection>> {
        Box::pin(async { Err(Self::unavailable()) })
    }

    fn current_task(&self) -> Option<TaskId> {
        None
    }

    fn wait(&self, _: Duration) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(async {})
    }

    fn close(&self) {}
}

impl ConnectionSource for Unreachable {
    fn acquire<'a>(
        &'a self,
        policy: ReadPolicy,
        _: Option<TxnOpening<'a>>,
    ) -> AcquisitionFuture<'a> {
        Box::pin(async move {
            let nowhere = ResourceReportSink::inert();
            acquire_routed(policy, Duration::MAX, &nowhere, |_| async {
                Err(RouteFailure {
                    error: Self::unavailable(),
                    release: None,
                    lost_unused: false,
                })
            })
            .await
        })
    }
}

/// `case` set up on an [`Unreachable`] database.
async fn set_up(case: &Case) -> SetUpCase<'_> {
    let mut set_up = case.set_up_offline().await.unwrap();
    let PreparedModel::Described(model) = PreparedModel::of(case).unwrap() else {
        panic!("the case has no mirror");
    };
    let database = Database::connect_serving_model(Unreachable, &ServingModel::new(model))
        .add_lifecycle_provider(set_up.ledger.provider())
        .await
        .unwrap();
    set_up.scoped = set_up.options.scope(database);
    set_up
}

#[tokio::test]
async fn an_input_whose_call_is_granted_no_connection_is_not_refused() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../..")
        .canonicalize()
        .unwrap();
    let case = |when: &str| {
        let text = format!("shape: rejected\nmodel: models/scalars.yaml\nwhen: {when}\n");
        Case::decode(&root, "case.yaml".to_owned(), &text).unwrap()
    };
    let query = "{ objectQuery: { target: parallax.compatibility.ScalarThing, predicate: { eq: { path: parallax.compatibility.ScalarThing.id, value: 1 } } } }";
    let write = "{ write: { mutation: amend, entity: parallax.compatibility.ScalarThing, row: { id: 1 } } }";
    for (input, when) in [("query", query), ("write", write)] {
        let case = case(when);
        let set_up = set_up(&case).await;
        let Err(Failure::Case(failure)) = run(&set_up, &ApiCalls::wire()).await else {
            panic!("the {input} met no failure");
        };
        assert!(
            failure.contains("presented 0 statement(s)")
                && failure.contains("(connection-unavailable)"),
            "{failure}"
        );
    }
}
