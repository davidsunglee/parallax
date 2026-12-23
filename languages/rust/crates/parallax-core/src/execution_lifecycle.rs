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
    AcquisitionActivity, AttemptActivity, CallEnd, CallParent, ConnectionHold, ConnectionOwner,
    FetchActivity, FinishedCall, FinishedCalls, InvocationActivity, ReadActivity, ReleaseActivity,
    StreamActivity, Unacquired,
};
pub(crate) use provider::InstalledProviders;

pub use diagnostic::{DatabaseFailureDiagnostic, FailureDiagnostic};
pub use event::{
    AcquisitionFailure, AcquisitionFinished, AcquisitionOutcome, AcquisitionStarted,
    ActivityFailure, AttemptFailure, AttemptPhase, DatabaseCallFinished, DatabaseCallKind,
    DatabaseCallOutcome, DatabaseCallStarted, ExecutionEvent, FlushFinished, FlushOutcome,
    FlushStarted, FlushTrigger, ReadFinished, ReadOutcome, ReadPurpose, ReadStarted,
    ReleaseFinished, ReleaseStarted, StreamBatchFinished, StreamBatchOutcome, StreamBatchStarted,
    StreamFinished, StreamOutcome, StreamStarted, TransactionAttemptFinished,
    TransactionAttemptOutcome, TransactionAttemptStarted, TransactionInvocationFinished,
    TransactionInvocationOutcome, TransactionInvocationStarted,
};
pub use provider::{
    BoxError, ExecutionId, HandlerError, LifecycleHandler, LifecycleProvider, PoolObservation,
    RootExecution, RootExecutionKind,
};

#[cfg(test)]
mod tests;
