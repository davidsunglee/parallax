use std::any::type_name;
use std::error::Error as StdError;
use std::fmt;
use std::hash::{BuildHasher, RandomState};
use std::sync::Arc;

use super::activity::{InvocationActivity, ReadActivity, StreamActivity};
use super::diagnostic::FailureDiagnostic;
use super::dispatcher::{LiveHandler, ObservedRoot};
use super::event::{ExecutionEvent, ReadPurpose};
use super::reentry::Delivering;
use crate::auto_retry::RetryPolicy;
use crate::concurrency::Concurrency;
use crate::error::{Error, ErrorKind};
use crate::model::EntityIdentity;
use crate::port::{
    AccessMode, DatabasePort, IsolationLevel, PoolMetricsSource, ResourceReport, ResourceReportSink,
};
use crate::provenance::{ModelEdition, RootId};
use crate::value::Uuid;

/// Any error a lifecycle callback fails with.
pub type BoxError = Box<dyn StdError + Send + Sync>;

/// What observes a Database: it opens a handler for each root execution it
/// takes an interest in, and is told what reaches no handler.
///
/// Its methods are called on whichever thread met the occasion, concurrently
/// for different roots, and none of them may block. A panic in one is not
/// caught: it unwinds through the operation that made the call.
pub trait LifecycleProvider: Send + Sync + 'static {
    /// The handler of `root`, or `None` to decline it, asked once per root
    /// before any of its work.
    ///
    /// # Errors
    ///
    /// Anything, which refuses the operation: it fails with a
    /// [`ErrorKind::Usage`] error coded `lifecycle-provider-failed`, whose
    /// source is this error.
    fn open(&self, root: &RootExecution) -> Result<Option<Box<dyn LifecycleHandler>>, BoxError>;

    /// Told that a handler this provider opened failed and receives nothing
    /// more of its root.
    fn report_handler_error(&self, _error: &LifecycleHandlerError) {}

    /// Told a fact about the Database's connections that no handler received.
    /// An adapter's own task may make the call, and so may a drop.
    fn report_resource(&self, _report: &ResourceReport) {}

    /// Offered `source` once, as the Database opens, for each connection pool
    /// it keeps. The Database holds the observation this answers until it
    /// closes, and `None` declines the pool.
    ///
    /// # Errors
    ///
    /// Anything, which fails the opening with a [`ErrorKind::Usage`] error
    /// coded `lifecycle-provider-failed`, whose source is this error.
    fn observe_pool(
        &self,
        _source: Arc<dyn PoolMetricsSource>,
    ) -> Result<Option<PoolObservation>, BoxError> {
        Ok(None)
    }
}

/// A provider's interest in one pool, which holds a value of the provider's
/// own. A Database drops it once its pools have closed, when their sources
/// answer [`PoolSample::Detached`](crate::port::PoolSample::Detached).
pub struct PoolObservation {
    _registration: Box<dyn Send>,
}

impl PoolObservation {
    #[must_use]
    pub fn new(registration: impl Send + 'static) -> Self {
        Self {
            _registration: Box::new(registration),
        }
    }
}

impl fmt::Debug for PoolObservation {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("PoolObservation(..)")
    }
}

/// What receives the events of one root execution, one at a time and in order.
/// A closure taking an event is one.
pub trait LifecycleHandler: Send + 'static {
    /// Receives `event`, on the task that runs the operation, or wherever the
    /// operation is dropped. It must not block, and an operation of the same
    /// Database it runs is refused as `lifecycle-reentered`.
    ///
    /// # Errors
    ///
    /// Anything, which ends delivery to this handler alone and is reported to
    /// the provider that opened it. The operation is unaffected.
    fn handle(&mut self, event: &ExecutionEvent<'_>) -> Result<(), BoxError>;

    /// The handler's name in a [`LifecycleHandlerError`]: its type's, unless it
    /// states another.
    fn type_name(&self) -> &'static str {
        type_name::<Self>()
    }
}

impl<F> LifecycleHandler for F
where
    F: FnMut(&ExecutionEvent<'_>) -> Result<(), BoxError> + Send + 'static,
{
    fn handle(&mut self, event: &ExecutionEvent<'_>) -> Result<(), BoxError> {
        self(event)
    }
}

/// The identity of one root execution: a random version 4 UUID.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ExecutionId(Uuid);

impl ExecutionId {
    /// An identity drawn from the keys a [`RandomState`] takes from the
    /// operating system, no two of which are the same.
    fn random() -> Self {
        const VERSION: u128 = 0xf000 << 64;
        const VARIANT: u128 = 0xc000 << 48;
        let keys = RandomState::new();
        let [high, low] = [0_u8, 1].map(|half| u128::from(keys.hash_one(half)));
        let random = (high << 64 | low) & !(VERSION | VARIANT);
        let versioned = random | (0x4000 << 64) | (0x8000 << 48);
        Self(Uuid::from_bytes(versioned.to_be_bytes()))
    }

    #[must_use]
    pub const fn as_uuid(&self) -> &Uuid {
        &self.0
    }
}

impl fmt::Display for ExecutionId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

/// The outermost operation a root execution is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RootExecutionKind {
    Read,
    TransactionInvocation,
    Stream,
}

impl RootExecutionKind {
    /// The kind as `m-execution-lifecycle` spells it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::TransactionInvocation => "transaction-invocation",
            Self::Stream => "stream",
        }
    }
}

/// One outermost operation and everything it causes, as a provider is asked
/// about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RootExecution {
    id: ExecutionId,
    kind: RootExecutionKind,
}

impl RootExecution {
    #[must_use]
    pub fn id(&self) -> ExecutionId {
        self.id
    }

    #[must_use]
    pub fn kind(&self) -> RootExecutionKind {
        self.kind
    }
}

/// The failure of a handler, which receives nothing more of its root. It names
/// the event by position alone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LifecycleHandlerError {
    pub(super) execution_id: ExecutionId,
    pub(super) sequence: u64,
    pub(super) activity_id: u64,
    pub(super) handler_type: &'static str,
    pub(super) provider_position: usize,
    pub(super) diagnostic: FailureDiagnostic,
}

impl LifecycleHandlerError {
    #[must_use]
    pub fn execution_id(&self) -> ExecutionId {
        self.execution_id
    }

    /// The sequence of the event the handler failed on.
    #[must_use]
    pub fn sequence(&self) -> u64 {
        self.sequence
    }

    /// The activity of the event the handler failed on.
    #[must_use]
    pub fn activity_id(&self) -> u64 {
        self.activity_id
    }

    #[must_use]
    pub fn handler_type(&self) -> &str {
        self.handler_type
    }

    /// The position, from zero, of the provider that opened the handler among
    /// the Database's, in the order they were added.
    #[must_use]
    pub fn provider_position(&self) -> usize {
        self.provider_position
    }

    #[must_use]
    pub fn diagnostic(&self) -> &FailureDiagnostic {
        &self.diagnostic
    }
}

/// The providers one Database holds, in the order they were added.
pub(super) struct Providers {
    pub(super) database: RootId,
    providers: Box<[Box<dyn LifecycleProvider>]>,
}

impl Providers {
    /// Calls `call` with this thread marked as inside a callback.
    pub(super) fn calling<T>(&self, call: impl FnOnce(&[Box<dyn LifecycleProvider>]) -> T) -> T {
        let _delivering = Delivering::enter(self.database);
        call(&self.providers)
    }

    fn report_resource(&self, report: ResourceReport) {
        self.calling(|providers| {
            for provider in providers {
                provider.report_resource(&report);
            }
        });
    }

    fn open_root(
        self: &Arc<Self>,
        kind: RootExecutionKind,
        abandonment: fn() -> Error,
    ) -> Result<Option<Arc<ObservedRoot>>, Error> {
        let root = RootExecution {
            id: ExecutionId::random(),
            kind,
        };
        let opened = self.calling(|providers| {
            providers
                .iter()
                .enumerate()
                .filter_map(|(provider_position, provider)| {
                    let live = |handler| LiveHandler {
                        provider_position,
                        handler,
                    };
                    provider
                        .open(&root)
                        .map(|opened| opened.map(live))
                        .transpose()
                })
                .collect::<Result<Vec<_>, BoxError>>()
        });
        let handlers = opened.map_err(|cause| {
            provider_failed(
                "a lifecycle provider failed to open a root execution, so the operation was \
                 refused before any of its work began",
                cause,
            )
        })?;
        Ok((!handlers.is_empty()).then(|| {
            let providers = Arc::clone(self);
            Arc::new(ObservedRoot::new(root.id, providers, handlers, abandonment))
        }))
    }
}

/// What observes a Database, if anything does. With no provider none of its
/// methods does more than find that out.
#[derive(Clone)]
pub(crate) struct InstalledProviders(Option<Arc<Providers>>);

impl InstalledProviders {
    pub(crate) fn new(database: RootId, providers: Vec<Box<dyn LifecycleProvider>>) -> Self {
        Self((!providers.is_empty()).then(|| {
            Arc::new(Providers {
                database,
                providers: providers.into_boxed_slice(),
            })
        }))
    }

    /// Where the Database's connections report what no handler is told: each
    /// provider, in order.
    pub(crate) fn resource_report_sink(&self) -> ResourceReportSink {
        match self.0.clone() {
            Some(installed) => {
                ResourceReportSink::new(move |report| installed.report_resource(*report))
            }
            None => ResourceReportSink::inert(),
        }
    }

    /// Offers each pool of `port` to each provider, in order, and adds what
    /// they register to `observations` as they do, so that a provider that
    /// fails or panics leaves there what those before it registered.
    pub(crate) fn observe_pools(
        &self,
        port: &dyn DatabasePort,
        observations: &mut Vec<PoolObservation>,
    ) -> Result<(), Error> {
        let Some(installed) = &self.0 else {
            return Ok(());
        };
        let sources = port.pool_metrics_sources();
        let observed = installed.calling(|providers| {
            sources
                .iter()
                .flat_map(|source| providers.iter().map(move |provider| (provider, source)))
                .try_for_each(|(provider, source)| {
                    observations.extend(provider.observe_pool(Arc::clone(source))?);
                    Ok(())
                })
        });
        observed.map_err(|cause| {
            provider_failed(
                "a lifecycle provider failed to observe a connection pool, so the database was \
                 not opened",
                cause,
            )
        })
    }

    /// Refuses an operation that starts inside a callback of this Database's
    /// own providers or handlers.
    pub(crate) fn refuse_reentry(&self) -> Result<(), Error> {
        match &self.0 {
            Some(installed) if Delivering::is_inside(installed.database) => Err(Error::new(
                ErrorKind::Usage,
                "lifecycle-reentered",
                "an operation cannot start inside a lifecycle callback of its own database: \
                 observe there, and act elsewhere",
            )),
            _ => Ok(()),
        }
    }

    /// The root some provider accepts, each of whose dropped activities fails
    /// with the one failure `abandonment` makes.
    fn open_root(
        &self,
        kind: RootExecutionKind,
        abandonment: fn() -> Error,
    ) -> Result<Option<Arc<ObservedRoot>>, Error> {
        match &self.0 {
            Some(installed) => installed.open_root(kind, abandonment),
            None => Ok(None),
        }
    }

    /// The Read that is a root of its own, of `target` for `purpose` under
    /// `edition`. It is unobserved where every provider declines the root.
    pub(crate) fn open_read(
        &self,
        target: &EntityIdentity,
        purpose: ReadPurpose,
        edition: &ModelEdition,
    ) -> Result<ReadActivity, Error> {
        let root = self.open_root(RootExecutionKind::Read, read_abandoned)?;
        Ok(root.map_or(ReadActivity::unobserved(), |root| {
            ReadActivity::root(&root, target, purpose, edition)
        }))
    }

    /// As [`Self::open_read`], the stream that is a root of its own, in pages of
    /// `page_size` roots. Its dropped activities fail with what `abandonment`
    /// makes.
    pub(crate) fn open_stream(
        &self,
        target: &EntityIdentity,
        purpose: ReadPurpose,
        page_size: u64,
        edition: &ModelEdition,
        abandonment: fn() -> Error,
    ) -> Result<StreamActivity, Error> {
        let root = self.open_root(RootExecutionKind::Stream, abandonment)?;
        Ok(root.map_or(StreamActivity::unobserved(), |root| {
            StreamActivity::root(&root, target, purpose, page_size, edition)
        }))
    }

    /// As [`Self::open_read`], the invocation of a transaction in
    /// `access_mode` at `isolation`, retried under `retry_policy`, which
    /// prefers `concurrency` where it writes. Its dropped activities fail with
    /// what `abandonment` makes.
    pub(crate) fn open_invocation(
        &self,
        access_mode: AccessMode,
        isolation: IsolationLevel,
        retry_policy: RetryPolicy,
        concurrency: Option<Concurrency>,
        abandonment: fn() -> Error,
    ) -> Result<InvocationActivity, Error> {
        let root = self.open_root(RootExecutionKind::TransactionInvocation, abandonment)?;
        Ok(root.map_or(InvocationActivity::unobserved(), |root| {
            InvocationActivity::root(&root, access_mode, isolation, retry_policy, concurrency)
        }))
    }
}

fn provider_failed(message: &'static str, cause: BoxError) -> Error {
    Error::new(ErrorKind::Usage, "lifecycle-provider-failed", message).with_source(cause.into())
}

fn read_abandoned() -> Error {
    Error::new(
        ErrorKind::Usage,
        "read-abandoned",
        "the read was dropped before it finished",
    )
}
