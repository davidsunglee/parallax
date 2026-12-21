use std::sync::Arc;

use super::LeasedConnection;
use crate::error::Error;
use crate::execution_authority::ExecutionAuthority;
use crate::port::{ConnectionSource, TxnMode};

/// Where one operation acquires its connections: every page of a stream and
/// every attempt of a transaction goes through the operation's one routing.
pub struct OperationRouting {
    source: Arc<dyn ConnectionSource>,
}

impl OperationRouting {
    #[must_use]
    pub fn new(authority: &ExecutionAuthority) -> Self {
        Self {
            source: Arc::clone(authority.source()),
        }
    }

    /// A connection running under the operation's authority, inside a
    /// transaction in the mode `transaction` states where it states one.
    ///
    /// # Errors
    ///
    /// When no connection could be acquired or the transaction could not
    /// begin.
    pub async fn acquire(&self, transaction: Option<TxnMode>) -> Result<LeasedConnection, Error> {
        Ok(LeasedConnection::new(
            self.source.acquire(transaction).await?,
        ))
    }
}
