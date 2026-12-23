use std::sync::Weak;

use parallax_core::{PoolMetricsSource, PoolPurpose, PoolSample, Route};

use crate::adapter::Pools;

/// The source of one of a runtime's pools. It holds them weakly: a provider
/// may keep a source for good, and the pools hold the sink that reaches the
/// provider.
pub(crate) struct PooledSource {
    pub(crate) pools: Weak<Pools>,
    pub(crate) route: Route,
    pub(crate) purpose: PoolPurpose,
}

impl PoolMetricsSource for PooledSource {
    fn route(&self) -> Route {
        self.route
    }

    fn purpose(&self) -> PoolPurpose {
        self.purpose
    }

    fn sample(&self) -> PoolSample {
        self.pools.upgrade().map_or(PoolSample::Detached, |pools| {
            pools.sample(self.route, self.purpose)
        })
    }
}
