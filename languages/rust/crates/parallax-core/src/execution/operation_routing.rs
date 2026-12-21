use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use super::LeasedConnection;
use crate::error::Error;
use crate::execution_authority::ExecutionAuthority;
use crate::port::{ConnectionSource, ReadPolicy, TxnMode};

/// Where one operation acquires its connections, and the policy it requests
/// them under: every page of a stream and every attempt of a transaction goes
/// through the operation's one routing, so one that moved to the writer stays
/// there.
pub(super) struct OperationRouting {
    source: Arc<dyn ConnectionSource>,
    policy: ReadPolicy,
    fell_back: AtomicBool,
}

impl OperationRouting {
    pub(super) fn new(authority: &ExecutionAuthority, policy: ReadPolicy) -> Self {
        Self {
            source: Arc::clone(authority.source()),
            policy,
            fell_back: AtomicBool::new(false),
        }
    }

    /// A connection running under the operation's authority, inside a
    /// transaction in the mode `transaction` states where it states one.
    pub(super) async fn acquire(
        &self,
        transaction: Option<TxnMode>,
    ) -> Result<LeasedConnection, Error> {
        let policy = if self.fell_back.load(Ordering::SeqCst) {
            ReadPolicy::WriterOnly
        } else {
            self.policy
        };
        let acquired = self.source.acquire(policy, transaction).await;
        let selection = match &acquired {
            Ok(routed) => routed.selection,
            Err(failed) => failed.selection,
        };
        if selection.fallback.is_some() {
            self.fell_back.store(true, Ordering::SeqCst);
        }
        Ok(LeasedConnection::new(acquired?.connection))
    }
}
