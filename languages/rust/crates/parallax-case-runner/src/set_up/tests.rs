use std::num::NonZeroUsize;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use parallax_core::{
    ConnectionAcquisitionError, ConnectionAcquisitionFuture, ConnectionAcquisitionReason,
    ConnectionSource, DatabaseAdapter, DatabaseAuthorization, DatabasePort, DeclaredRoutes,
    Dialect, PoolMetricsSource, PortConnection, PortError, PortFuture, ReadPolicy,
    ResourceReportSink, RouteFailure, TaskId, TransactionOpening, acquire_routed,
};

use super::options::Options;
use super::{Placement, Store};
use crate::api_calls::ApiCalls;
use crate::case::Case;

/// A database that opens and then grants no connection.
#[derive(Clone)]
struct Unreachable;

impl Unreachable {
    fn unavailable() -> PortError {
        PortError::Acquisition(ConnectionAcquisitionError::new(
            ConnectionAcquisitionReason::Unavailable,
            None,
        ))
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
        _: Option<TransactionOpening<'a>>,
    ) -> ConnectionAcquisitionFuture<'a> {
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
        let placed = (Options::of(&case).unwrap(), Placement::of(&case).unwrap());
        let set_up = case
            .connect(placed, Store::Offline(Arc::default()), Unreachable)
            .await
            .unwrap();
        let Err(failure) = set_up.perform(&ApiCalls::wire()).await else {
            panic!("the {input} met no failure");
        };
        let failure = failure.to_string();
        assert!(
            failure.contains("presented 0 statement(s)")
                && failure.contains("(connection-unavailable)"),
            "{failure}"
        );
    }
}
