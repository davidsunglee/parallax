use std::sync::Arc;

use parallax_core::{
    AcquisitionFuture, ConnectionSource, PortConnection, ReadPolicy, TxnMode, acquire_routed,
};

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
}

impl ConnectionSource for PostgresConnectionSource {
    fn acquire(&self, policy: ReadPolicy, transaction: Option<TxnMode>) -> AcquisitionFuture<'_> {
        Box::pin(acquire_routed(policy, async move |route| {
            let pool = self.pools.serving(route);
            pool.acquire_set_up(pool.deadline(), self.set_role.as_deref(), transaction)
                .await
                .map(|lease| Box::new(lease) as Box<dyn PortConnection>)
        }))
    }
}
