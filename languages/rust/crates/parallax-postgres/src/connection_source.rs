use std::sync::Arc;

use parallax_core::{
    AcquisitionFuture, ConnectionSource, PortConnection, ReadPolicy, RouteFailure, RouteStep,
    TxnMode, acquire_routed,
};
use tokio::time::Instant;

use crate::adapter::Pools;
use crate::role::PostgresRole;

/// Leases each route's connections under the login its pool dials with, or
/// under a role that login takes for each lease.
pub(crate) struct PostgresConnectionSource {
    pools: Arc<Pools>,
    /// The statement that takes the role, spelled once.
    set_role: Option<String>,
}

impl PostgresConnectionSource {
    pub(crate) fn new(pools: Arc<Pools>, role: Option<&PostgresRole>) -> Self {
        Self {
            pools,
            set_role: role.map(PostgresRole::set_role),
        }
    }

    /// A connection of the route `step` names, set up by the time it states
    /// after `started`. One acquisition at a time waits on a route that is out
    /// of reach, of those that may leave it.
    async fn serve(
        &self,
        step: RouteStep,
        started: Instant,
        transaction: Option<TxnMode>,
    ) -> Result<Box<dyn PortConnection>, RouteFailure> {
        let pool = self.pools.serving(step.route);
        let _probe = if step.may_fall_back {
            pool.probe_outage()?
        } else {
            None
        };
        let deadline = started + step.within;
        let lease = pool
            .acquire_set_up(deadline, self.set_role.as_deref(), transaction)
            .await?;
        Ok(Box::new(lease))
    }
}

impl ConnectionSource for PostgresConnectionSource {
    fn acquire(&self, policy: ReadPolicy, transaction: Option<TxnMode>) -> AcquisitionFuture<'_> {
        Box::pin(async move {
            let started = Instant::now();
            acquire_routed(policy, self.pools.acquire_timeout(), |step| {
                self.serve(step, started, transaction)
            })
            .await
        })
    }
}
