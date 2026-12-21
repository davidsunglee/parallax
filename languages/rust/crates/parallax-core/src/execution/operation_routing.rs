use std::sync::Arc;

use super::LeasedConnection;
use crate::error::Error;
use crate::execution_authority::ExecutionAuthority;
use crate::port::{ConnectionSource, ReadPolicy, TxnMode};

/// Where one operation acquires its connections, and the policy it requests
/// them under: every page of a stream and every attempt of a transaction goes
/// through the operation's one routing.
pub(super) struct OperationRouting {
    source: Arc<dyn ConnectionSource>,
    policy: ReadPolicy,
}

impl OperationRouting {
    pub(super) fn new(authority: &ExecutionAuthority, policy: ReadPolicy) -> Self {
        Self {
            source: Arc::clone(authority.source()),
            policy,
        }
    }

    /// A connection running under the operation's authority, inside a
    /// transaction in the mode `transaction` states where it states one.
    pub(super) async fn acquire(
        &self,
        transaction: Option<TxnMode>,
    ) -> Result<LeasedConnection, Error> {
        let routed = self.source.acquire(self.policy, transaction).await?;
        Ok(LeasedConnection::new(routed.connection))
    }
}
