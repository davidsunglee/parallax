//! Execution lifecycle: the events a root execution delivers to the handlers
//! its Database's providers opened for it, and what reaches a provider outside
//! any root.

mod activity;
mod diagnostic;
mod dispatcher;
mod event;
mod provider;
mod reentry;

pub(crate) use activity::{
    CallParent, ConnectionHold, ConnectionOwner, ReadActivity, ReleaseActivity, Unacquired,
};
pub(crate) use provider::InstalledProviders;

pub use diagnostic::{DatabaseFailureDiagnostic, FailureDiagnostic};
pub use event::{
    AcquisitionFailure, AcquisitionFinished, AcquisitionOutcome, AcquisitionStarted,
    ActivityFailure, DatabaseCallFinished, DatabaseCallKind, DatabaseCallOutcome,
    DatabaseCallStarted, ExecutionEvent, ReadFinished, ReadOutcome, ReadPurpose, ReadStarted,
    ReleaseFinished, ReleaseStarted,
};
pub use provider::{
    BoxError, ExecutionId, HandlerError, LifecycleHandler, LifecycleProvider, RootExecution,
    RootExecutionKind,
};

#[cfg(test)]
mod tests;
