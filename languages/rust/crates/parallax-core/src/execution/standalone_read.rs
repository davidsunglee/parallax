use std::sync::Arc;

use super::{AdoptedSelection, OperationRouting, Runtime};
use crate::error::Error;
use crate::execution_authority::ExecutionAuthority;
use crate::port::ReadPolicy;
use crate::provenance::{Origin, RootId};
use crate::read_delivery::FetchedGraph;
use crate::read_planning::ReadPlan;

/// One read operation outside any transaction: a single read, or every page
/// of a stream. Each plan it reads runs under the one selection it adopted,
/// on a connection leased for that plan alone.
pub struct StandaloneRead<X> {
    runtime: Arc<Runtime<X>>,
    routing: OperationRouting,
    adopted: Arc<AdoptedSelection<X>>,
}

impl<X> StandaloneRead<X> {
    /// The read of `runtime` under `authority`, on the route `policy`
    /// requests, adopting the selection the root serves now. It acquires
    /// nothing until it reads. The caller has checked that the runtime
    /// declares that route, as
    /// [`DeclaredRoutes::require_route_for`](crate::port::DeclaredRoutes::require_route_for)
    /// does.
    #[must_use]
    pub fn begin(
        runtime: &Arc<Runtime<X>>,
        authority: &ExecutionAuthority,
        policy: ReadPolicy,
    ) -> Self {
        Self {
            runtime: Arc::clone(runtime),
            routing: OperationRouting::new(authority, policy),
            adopted: runtime.adopt(),
        }
    }

    /// The root the read runs on.
    #[must_use]
    pub fn root(&self) -> RootId {
        self.runtime.id()
    }

    /// The selection the read adopted, with its statements.
    #[must_use]
    pub fn adopted_selection(&self) -> &Arc<AdoptedSelection<X>> {
        &self.adopted
    }

    /// Runs `plan` on a connection leased for it, whose release starts before
    /// this answers, and answers the origin its rows carry.
    ///
    /// # Errors
    ///
    /// When no connection could be acquired, or the statement fails.
    pub async fn read(&self, plan: &ReadPlan) -> Result<(FetchedGraph, Origin), Error> {
        let leased = self.routing.acquire(None).await?;
        let fetched = self
            .runtime
            .read(leased.connection(), plan, None, &self.adopted)
            .await;
        leased.release();
        fetched.map(|fetched| (fetched, Origin::Standalone))
    }
}
