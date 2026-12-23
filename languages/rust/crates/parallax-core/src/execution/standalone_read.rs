use std::sync::Arc;

use super::{AdoptedSelection, OperationRouting, ReadConnection, Runtime, StreamRead};
use crate::error::Error;
use crate::execution_authority::ExecutionAuthority;
use crate::execution_lifecycle::{FetchActivity, ReadPurpose, StreamActivity};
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
    pub(super) fn runtime(&self) -> &Arc<Runtime<X>> {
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
        let read = self.runtime.lifecycle.open_read(
            plan.target(self.adopted.model()),
            purpose,
            self.adopted.edition(),
        )?;
        self.run(read, plan, |fetched| publish(fetched, Origin::Standalone))
            .await
    }

    /// Opens the stream of what `plan` reads in pages of `batch_size` roots, for
    /// `purpose`, as a root execution of its own, and answers it with the plan of
    /// its first page. It acquires nothing.
    ///
    /// # Errors
    ///
    /// As [`Runtime::refuse_reentry`] and [`ReadPlan::streamed`], and when a
    /// lifecycle provider refuses the root.
    pub fn stream(
        self,
        plan: ReadPlan,
        batch_size: u64,
        purpose: ReadPurpose,
    ) -> Result<(StreamRead<'static, X>, ReadPlan), Error> {
        self.runtime.refuse_reentry()?;
        let first = plan.streamed(batch_size)?;
        let activity = self.runtime.lifecycle.open_stream(
            first.target(self.adopted.model()),
            purpose,
            batch_size,
            self.adopted.edition(),
            StreamRead::<X>::abandonment,
        )?;
        Ok((StreamRead::standalone(self, activity), first))
    }

    /// Runs `plan`, a page of `stream`, on a connection leased for it, and
    /// answers what it fetched once that connection is released.
    pub(super) async fn page(
        &self,
        stream: &StreamActivity,
        plan: &ReadPlan,
    ) -> Result<(FetchedGraph, Origin), Error> {
        self.runtime.refuse_reentry()?;
        self.run(stream.batch(), plan, |fetched| {
            Ok((fetched, Origin::Standalone))
        })
        .await
    }

    async fn run<T>(
        &self,
        activity: impl FetchActivity,
        plan: &ReadPlan,
        publish: impl FnOnce(FetchedGraph) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let connection = ReadConnection::Leased(&self.routing);
        self.runtime
            .run_fetch(activity, connection, plan, None, &self.adopted, publish)
            .await
    }
}
