use std::sync::Arc;

use parallax_core::{
    ConnectionAcquisitionFuture, ConnectionSource, PortConnection, ReadPolicy, RouteFailure,
    RouteStep, TransactionOpening, acquire_routed,
};
use tokio::time::Instant;

use crate::adapter::Pools;
use crate::readiness::ReaderProof;
use crate::role::PostgresRole;

/// Leases each route's connections under the login its pool dials with, or
/// under a role that login takes for each lease.
pub(crate) struct PostgresConnectionSource {
    pools: Arc<Pools>,
    /// The login the writer authenticated, which a reader still to be proved
    /// must share.
    login: Arc<str>,
    /// The statement that takes the role, spelled once.
    set_role: Option<String>,
}

impl PostgresConnectionSource {
    pub(crate) fn new(pools: Arc<Pools>, login: Arc<str>, role: Option<&PostgresRole>) -> Self {
        Self {
            pools,
            login,
            set_role: role.map(PostgresRole::set_role),
        }
    }

    /// A connection of the route `step` names, set up by the time it states
    /// after `started`. A refused reader is not asked, and one refused
    /// meanwhile fails the acquisition as refused whatever else it met. One
    /// acquisition at a time waits on a route that is out of reach, of those
    /// that may leave it.
    async fn serve(
        &self,
        step: RouteStep,
        started: Instant,
        transaction: Option<TransactionOpening<'_>>,
    ) -> Result<Box<dyn PortConnection>, RouteFailure> {
        let (pool, proof) = self.pools.serving(step.route, &self.login);
        let probe = if step.may_fall_back {
            pool.probe_outage()
        } else {
            Ok(None)
        };
        // Read after the outage, so that a refusal outranks it.
        let proof = proof.map(ReaderProof::owed).transpose()?.flatten();
        let _probe = probe?;
        let deadline = started + step.within;
        let lease = pool
            .acquire_set_up(deadline, proof, self.set_role.as_deref(), transaction)
            .await
            .map_err(|failure| match proof.map(ReaderProof::owed) {
                Some(Err(refusal)) => RouteFailure {
                    release: failure.release,
                    ..refusal.into()
                },
                _ => failure,
            })?;
        Ok(Box::new(lease))
    }
}

impl ConnectionSource for PostgresConnectionSource {
    fn acquire<'a>(
        &'a self,
        policy: ReadPolicy,
        transaction: Option<TransactionOpening<'a>>,
    ) -> ConnectionAcquisitionFuture<'a> {
        Box::pin(async move {
            let started = Instant::now();
            acquire_routed(
                policy,
                self.pools.acquire_timeout(),
                self.pools.sink(),
                |step| self.serve(step, started, transaction),
            )
            .await
        })
    }
}
