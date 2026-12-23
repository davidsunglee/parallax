use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use super::LeasedConnection;
use crate::error::Error;
use crate::execution_authority::ExecutionAuthority;
use crate::execution_lifecycle::{ConnectionOwner, Unacquired};
use crate::port::{
    AcquisitionReason, ConnectionSource, FailedAcquisition, PortError, ReadPolicy,
    ResourceReportSink, RouteSelection, TxnMode,
};

/// Where one operation acquires its connections, and the policy it requests
/// them under: every page of a stream and every attempt of a transaction goes
/// through the operation's one routing, so one that moved to the writer stays
/// there.
pub(super) struct OperationRouting {
    source: Arc<dyn ConnectionSource>,
    policy: ReadPolicy,
    fell_back: AtomicBool,
    resource_reports: ResourceReportSink,
}

impl OperationRouting {
    pub(super) fn new(
        authority: &ExecutionAuthority,
        policy: ReadPolicy,
        resource_reports: &ResourceReportSink,
    ) -> Self {
        Self {
            source: Arc::clone(authority.source()),
            policy,
            fell_back: AtomicBool::new(false),
            resource_reports: resource_reports.clone(),
        }
    }

    /// A connection running under the operation's authority, inside a
    /// transaction in the mode `transaction` states where it states one. It is
    /// acquired, and later released, under `owner`.
    pub(super) async fn acquire(
        &self,
        owner: ConnectionOwner,
        transaction: Option<TxnMode>,
    ) -> Result<LeasedConnection, Error> {
        let policy = if self.fell_back.load(Ordering::SeqCst) {
            ReadPolicy::WriterOnly
        } else {
            self.policy
        };
        let mut acquisition = owner.acquisition(Some(policy), &self.resource_reports);
        let acquired = self.source.acquire(policy, transaction).await;
        acquisition.answered();
        match acquired {
            Ok(routed) => {
                self.record(routed.selection);
                let leased = LeasedConnection::new(routed.connection, acquisition.hold());
                acquisition.acquired(routed.selection);
                Ok(leased)
            }
            Err(failed) => {
                self.record(failed.selection);
                let unacquired = Unacquired {
                    reason: reason(&failed),
                    release: failed.failure.release.clone(),
                    selection: failed.selection,
                };
                let failure = Error::from(failed);
                acquisition.failed(&failure, &unacquired);
                Err(failure)
            }
        }
    }

    fn record(&self, selection: RouteSelection) {
        if selection.fallback.is_some() {
            self.fell_back.store(true, Ordering::SeqCst);
        }
    }
}

/// Why `failed` gave no connection: its own reason where it states one, and
/// otherwise that preparing the connection failed, as beginning its
/// transaction may.
fn reason(failed: &FailedAcquisition) -> AcquisitionReason {
    match &failed.failure.error {
        PortError::Acquisition(refused) => refused.reason(),
        _ => AcquisitionReason::PreparationFailed,
    }
}
