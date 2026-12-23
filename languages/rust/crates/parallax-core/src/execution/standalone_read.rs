use std::sync::Arc;

use super::{AdoptedSelection, OperationRouting, Runtime};
use crate::error::Error;
use crate::execution_authority::ExecutionAuthority;
use crate::execution_lifecycle::{ReadActivity, ReadPurpose};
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
    ///
    /// # Errors
    ///
    /// As [`Runtime::refuse_reentry`], before anything is adopted.
    pub fn begin(
        runtime: &Arc<Runtime<X>>,
        authority: &ExecutionAuthority,
        policy: ReadPolicy,
    ) -> Result<Self, Error> {
        runtime.refuse_reentry()?;
        Ok(Self {
            runtime: Arc::clone(runtime),
            routing: OperationRouting::new(authority, policy, &runtime.resource_reports),
            adopted: runtime.adopt(),
        })
    }

    /// The root the read runs on.
    #[must_use]
    pub fn root(&self) -> RootId {
        self.runtime.id()
    }

    /// The runtime the read runs on.
    #[must_use]
    pub fn runtime(&self) -> &Arc<Runtime<X>> {
        &self.runtime
    }

    /// The selection the read adopted, with its statements.
    #[must_use]
    pub fn adopted_selection(&self) -> &Arc<AdoptedSelection<X>> {
        &self.adopted
    }

    /// Runs `plan` as a root execution of its own, on a connection leased for
    /// it, and answers what `publish` makes of what it fetched. The connection
    /// is released before that, and the root ends after it.
    ///
    /// # Errors
    ///
    /// As [`Runtime::refuse_reentry`], when a lifecycle provider refuses the
    /// root, no connection could be acquired, or a statement fails, and as
    /// `publish` does.
    pub async fn read<T>(
        &self,
        plan: &ReadPlan,
        purpose: ReadPurpose,
        publish: impl FnOnce(FetchedGraph, Origin) -> Result<T, Error>,
    ) -> Result<T, Error> {
        self.runtime.refuse_reentry()?;
        let target = plan.includes().entity(0);
        let read = self.runtime.lifecycle.open_read(
            self.adopted.model().entity_by_id(target).identity(),
            purpose,
            self.adopted.edition(),
        )?;
        let published = self
            .fetch(&read, plan)
            .await
            .and_then(|fetched| publish(fetched, Origin::Standalone));
        read.finished(&published);
        published
    }

    /// Runs `plan`, a page of a stream, on a connection leased for it, whose
    /// release starts before this answers.
    ///
    /// # Errors
    ///
    /// As [`Runtime::refuse_reentry`], and when no connection could be
    /// acquired or a statement fails.
    pub async fn page(&self, plan: &ReadPlan) -> Result<(FetchedGraph, Origin), Error> {
        self.runtime.refuse_reentry()?;
        let fetched = self.fetch(&ReadActivity::unobserved(), plan).await?;
        Ok((fetched, Origin::Standalone))
    }

    /// What `plan` fetches as `read`, on a connection released by then.
    async fn fetch(&self, read: &ReadActivity, plan: &ReadPlan) -> Result<FetchedGraph, Error> {
        let leased = self.routing.acquire(read.connection_owner(), None).await?;
        let fetched = self
            .runtime
            .read(
                read.call_parent(),
                leased.connection(),
                plan,
                None,
                &self.adopted,
            )
            .await;
        leased.release().await;
        fetched
    }
}
