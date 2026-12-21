use std::sync::Arc;

use super::LeasedConnection;
use crate::error::Error;
use crate::execution_authority::ExecutionAuthority;
use crate::port::{ConnectionSource, TxnMode};

/// Where one operation acquires its connections: every page of a stream and
/// every attempt of a transaction goes through the operation's one routing.
pub(super) struct OperationRouting {
    source: Arc<dyn ConnectionSource>,
}

impl OperationRouting {
    pub(super) fn new(authority: &ExecutionAuthority) -> Self {
        Self {
            source: Arc::clone(authority.source()),
        }
    }

    /// A connection running under the operation's authority, inside a
    /// transaction in the mode `transaction` states where it states one.
    pub(super) async fn acquire(
        &self,
        transaction: Option<TxnMode>,
    ) -> Result<LeasedConnection, Error> {
        Ok(LeasedConnection::new(
            self.source.acquire(transaction).await?,
        ))
    }
}
