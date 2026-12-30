//! Execution: the runtime a database root owns, the selection each of its
//! operations adopts, the attempts a transaction runs in, and one attempt's
//! connection, from its begin to its end.

mod key_allocation;
mod leased_connection;
mod operation_routing;
mod scoped_runtime;
mod selection;
mod serving_model;
mod standalone_read;
mod stream_read;
mod txn_attempt;

use std::future::Future;
use std::num::NonZeroUsize;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use crate::auto_retry::RetryPolicy;
use crate::concurrency::Concurrency;
use crate::error::{Error, ErrorKind};
use crate::execution_authority::ExecutionAuthority;
use crate::execution_lifecycle::{
    CallParent, ConnectionOwner, FetchActivity, InstalledProviders, LifecycleProvider,
    PoolObservation, Unacquired,
};
use crate::port::{
    AccessMode, CleanupOccasion, DatabaseAdapter, DatabaseAuthorization, DatabasePort,
    DeclaredRoutes, IsolationLevel, PortConnection, PortError, ResourceReportSink, Route,
    RouteSelection, RoutedConnection, TaskId,
};
use crate::provenance::RootId;
use crate::read_delivery::{self, FetchedGraph};
use crate::read_planning::ReadPlan;
use crate::value::Timestamp;
use key_allocation::KeyAllocator;
use leased_connection::LeasedConnection;
use operation_routing::OperationRouting;

pub use scoped_runtime::{ContextSource, ScopedDatabaseRuntime};
pub use selection::{AdoptedSelection, ModelSelection};
pub use serving_model::ServingModel;
pub use standalone_read::StandaloneRead;
pub use stream_read::StreamRead;
pub use txn_attempt::TransactionAttempt;

/// The clock a database root reads Transaction Instants from.
///
/// Parallax calls `now` at most once per transaction attempt: when the first
/// temporal write that survives coalescing settles, as its flush plans it or
/// once that flush has read the coverage the write reaches beyond the rows
/// it holds; never for an attempt that only reads or writes non-temporal
/// entities. Every milestone the attempt opens or closes takes that one
/// instant, across a flush a read forces and the commit's alike, and a
/// replay reads the clock afresh.
///
/// A clock that answers one instant twice makes the second attempt's
/// write to the same object a Temporal Conflict, since a milestone closes
/// only at an instant after it opened. A test's clock steps:
///
/// ```
/// use std::sync::atomic::{AtomicI64, Ordering};
///
/// use parallax_core::{Clock, Timestamp};
///
/// let next = AtomicI64::new(1_704_067_200_000_000);
/// let clock = move || {
///     let micros = next.fetch_add(1_000_000, Ordering::Relaxed);
///     Timestamp::from_unix_microseconds(micros).unwrap()
/// };
/// assert!(clock.now() < clock.now());
/// ```
pub trait Clock: Send + Sync + 'static {
    /// The current instant.
    fn now(&self) -> Timestamp;
}

impl<F: Fn() -> Timestamp + Send + Sync + 'static> Clock for F {
    fn now(&self) -> Timestamp {
        self()
    }
}

/// What a database root owns: the open port, the Serving Model whose
/// current selection it serves, the selection its operations last adopted
/// with the statements rendered for it, the keys it reserved from its key
/// sequences, the clock its attempts read their Transaction Instants from,
/// and the providers that observe it. `X` is what the lifecycle extension
/// attaches to each selection. Dropping it closes the port, and only then lets
/// go of what observes the port's pools.
pub struct DatabaseRuntime<X> {
    id: RootId,
    port: Box<dyn DatabasePort>,
    serving_model: Arc<ServingModel<X>>,
    statement_cache_capacity: NonZeroUsize,
    adopted: Mutex<Option<Arc<AdoptedSelection<X>>>>,
    keys: KeyAllocator,
    clock: Box<dyn Clock>,
    lifecycle: InstalledProviders,
    /// Where a release no handler was told of is reported.
    resource_reports: ResourceReportSink,
    /// Under a lock only because a registration need not be `Sync`, and the
    /// scopes that share this are.
    pool_observations: Mutex<Vec<PoolObservation>>,
}

impl<X> Drop for DatabaseRuntime<X> {
    fn drop(&mut self) {
        self.port.close();
    }
}

impl<X> std::fmt::Debug for DatabaseRuntime<X> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("DatabaseRuntime")
            .field("dialect", &self.port.dialect().name())
            .field("serving", self.serving_model.current().edition())
            .finish_non_exhaustive()
    }
}

impl<X> DatabaseRuntime<X> {
    /// Runs `plan` on `connection` under `adopted`, its Database Calls under
    /// `parent` and each fetch locking where its entity's strategy under
    /// `preference` is Locking. Only a writable attempt's read carries a
    /// preference.
    async fn read(
        &self,
        parent: CallParent<'_>,
        connection: &dyn PortConnection,
        plan: &ReadPlan,
        preference: Option<Concurrency>,
        adopted: &AdoptedSelection<X>,
    ) -> Result<FetchedGraph, Error> {
        read_delivery::read(
            parent,
            connection,
            plan,
            preference,
            (
                adopted.model(),
                adopted.statements(),
                adopted.binding(),
                adopted.edition(),
            ),
        )
        .await
    }

    /// Runs `plan` as `activity` on `connection`, as [`Self::read`] does, and
    /// answers what `publish` makes of what it fetched. A connection leased for
    /// the plan is released before that, and `activity` finishes after it.
    async fn run_fetch<T>(
        &self,
        activity: impl FetchActivity,
        connection: ReadConnection<'_>,
        plan: &ReadPlan,
        preference: Option<Concurrency>,
        adopted: &AdoptedSelection<X>,
        publish: impl FnOnce(FetchedGraph) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let published = self
            .fetch(&activity, connection, plan, preference, adopted)
            .await
            .and_then(publish);
        activity.finished(&published);
        published
    }

    async fn fetch(
        &self,
        activity: &impl FetchActivity,
        connection: ReadConnection<'_>,
        plan: &ReadPlan,
        preference: Option<Concurrency>,
        adopted: &AdoptedSelection<X>,
    ) -> Result<FetchedGraph, Error> {
        let leased = match connection {
            ReadConnection::Held(connection) => {
                return self
                    .read(
                        activity.call_parent(),
                        connection,
                        plan,
                        preference,
                        adopted,
                    )
                    .await;
            }
            ReadConnection::Leased(routing) => {
                routing.acquire(activity.connection_owner(), None).await?
            }
        };
        let fetched = self
            .read(
                activity.call_parent(),
                leased.connection(),
                plan,
                preference,
                adopted,
            )
            .await;
        leased.release().await;
        fetched
    }

    /// Opens `adapter` to serve the selections `serving_model` holds,
    /// reading Transaction Instants from `clock`. Each selection an
    /// operation adopts keeps at most `statement_cache_capacity` rendered
    /// statements. Nothing is opened for a capacity of zero or where the
    /// current selection's binding is for another backend than the
    /// adapter's. `providers` observe the root, in order, from before the
    /// adapter opens, and are offered its pools once it has.
    ///
    /// # Errors
    ///
    /// A [`ErrorKind::Usage`] error coded `statement-cache-capacity-invalid`
    /// for a zero capacity, then `connect-backend-mismatch` for a binding of
    /// another backend, the adapter's failure to open, and then one coded
    /// `lifecycle-provider-failed` for a provider that fails to observe a pool.
    pub async fn open(
        adapter: &dyn DatabaseAdapter,
        serving_model: Arc<ServingModel<X>>,
        statement_cache_capacity: usize,
        clock: Box<dyn Clock>,
        providers: Vec<Box<dyn LifecycleProvider>>,
    ) -> Result<Self, Error> {
        let capacity = NonZeroUsize::new(statement_cache_capacity).ok_or_else(|| {
            Error::new(
                ErrorKind::Usage,
                "statement-cache-capacity-invalid",
                "the statement cache holds at least one statement",
            )
        })?;
        let current = serving_model.current();
        let (backend, dialect) = (current.binding().dialect(), adapter.dialect());
        if backend.name() != dialect.name() {
            return Err(Error::new(
                ErrorKind::Usage,
                "connect-backend-mismatch",
                format!(
                    "the binding places the model for {}, and the adapter speaks {}",
                    backend.name(),
                    dialect.name()
                ),
            ));
        }
        let id = RootId::next();
        let lifecycle = InstalledProviders::new(id, providers);
        let resource_reports = lifecycle.resource_report_sink();
        let port = open_port(adapter, capacity, resource_reports.clone()).await?;
        let mut runtime = Self {
            id,
            port,
            serving_model,
            statement_cache_capacity: capacity,
            adopted: Mutex::new(None),
            keys: KeyAllocator::default(),
            clock,
            lifecycle,
            resource_reports,
            pool_observations: Mutex::default(),
        };
        let observations = runtime.pool_observations.get_mut();
        runtime.lifecycle.observe_pools(
            runtime.port.as_ref(),
            observations.unwrap_or_else(PoisonError::into_inner),
        )?;
        Ok(runtime)
    }

    /// Refuses an operation of this root that starts inside one of its own
    /// providers' or handlers' callbacks, which an operation checks at its
    /// first poll and before anything else.
    ///
    /// # Errors
    ///
    /// A [`ErrorKind::Usage`] error coded `lifecycle-reentered`.
    pub fn refuse_reentry(&self) -> Result<(), Error> {
        self.lifecycle.refuse_reentry()
    }

    /// The root this runtime serves: the managed source whose published
    /// values its writes accept.
    #[must_use]
    pub fn id(&self) -> RootId {
        self.id
    }

    /// The selection the Serving Model holds now, with the statements this
    /// root rendered for it: the pair the root last adopted where that
    /// selection's publication is still current, and otherwise the current
    /// selection with an empty cache, which the root keeps for the
    /// operations after. Every successful publication starts the root cold,
    /// one that puts back a selection it served before included. The
    /// Serving Model is read under the root's lock, so an operation adopting
    /// late never puts back a pair another already replaced.
    #[must_use]
    pub fn adopt(&self) -> Arc<AdoptedSelection<X>> {
        let mut adopted = self.adopted.lock().unwrap_or_else(PoisonError::into_inner);
        let current = self.serving_model.publication();
        match &*adopted {
            Some(held) if held.adopted_from(&current) => Arc::clone(held),
            _ => {
                let fresh = Arc::new(AdoptedSelection::new(
                    current,
                    self.statement_cache_capacity,
                ));
                *adopted = Some(Arc::clone(&fresh));
                fresh
            }
        }
    }

    /// The routes the adapter serves, which a read policy is judged against.
    #[must_use]
    pub fn declared_routes(&self) -> DeclaredRoutes {
        self.port.declared_routes()
    }

    /// The scope of work that runs as the deployment's own login, derived
    /// without acquiring a connection.
    #[must_use]
    pub fn using_database_login(self: &Arc<Self>) -> ScopedDatabaseRuntime<X> {
        let authority = ExecutionAuthority::for_database_login(self.port.as_ref());
        ScopedDatabaseRuntime::new(Arc::clone(self), authority)
    }

    /// The scope of work that runs for `subject` under `authorization`,
    /// derived without acquiring a connection.
    ///
    /// # Errors
    ///
    /// A [`ErrorKind::Usage`] error coded `principal-invalid` for an empty
    /// subject, one that starts `db-login:`, and an authorization the adapter
    /// did not define.
    pub fn using_principal(
        self: &Arc<Self>,
        subject: &str,
        authorization: DatabaseAuthorization,
    ) -> Result<ScopedDatabaseRuntime<X>, Error> {
        let authority =
            ExecutionAuthority::for_principal(self.port.as_ref(), subject, authorization)?;
        Ok(ScopedDatabaseRuntime::new(Arc::clone(self), authority))
    }

    /// The connection key reservations run on, under the deployment's login
    /// whatever authority the work needing a key runs under. It is acquired, and
    /// later released, under `owner`.
    async fn acquire_for_reservation(
        &self,
        owner: ConnectionOwner,
    ) -> Result<LeasedConnection, Error> {
        let mut acquisition = owner.acquisition(None, &self.resource_reports);
        let acquired = self.port.acquire_for_reservation().await;
        acquisition.answered();
        let selection = RouteSelection {
            route: Route::Writer,
            fallback: None,
        };
        match acquired {
            Ok(connection) => {
                let routed = RoutedConnection {
                    connection,
                    selection,
                };
                Ok(LeasedConnection::granted(acquisition, routed))
            }
            Err(error) => {
                let unacquired = Unacquired::of(selection, &error, None);
                let failure = Error::from(error);
                acquisition.failed(&failure, &unacquired);
                Err(failure)
            }
        }
    }

    /// The task being polled on the calling thread, as the adapter names it.
    #[must_use]
    pub fn current_task(&self) -> Option<TaskId> {
        self.port.current_task()
    }

    fn wait(&self, duration: Duration) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        self.port.wait(duration)
    }
}

/// What a plan runs on.
enum ReadConnection<'r> {
    /// A connection leased of this routing for the plan alone.
    Leased(&'r OperationRouting),
    Held(&'r dyn PortConnection),
}

/// The port `adapter` opens, having reported to `sink` what releasing the
/// connection of a failed readiness proof met.
async fn open_port(
    adapter: &dyn DatabaseAdapter,
    prepared_statements: NonZeroUsize,
    sink: ResourceReportSink,
) -> Result<Box<dyn DatabasePort>, PortError> {
    let opened = adapter.open(prepared_statements, sink.clone()).await;
    if let Err(PortError::Startup(unready)) = &opened
        && let Some(release) = unready.release()
    {
        sink.report_cleanup(CleanupOccasion::Startup, release);
    }
    opened
}

/// The error a transaction closure returns. A business error ends the
/// invocation even when an earlier conflict has already forced rollback.
pub trait TransactionError: From<Error> {
    /// Return the original error (or its clone) when propagating a Parallax
    /// failure. Return `None` for an application decision, even if it keeps
    /// the failure as a source. Only the failure that doomed this attempt
    /// can authorize a retry.
    fn parallax_error(&self) -> Option<&Error>;
}

impl TransactionError for Error {
    fn parallax_error(&self) -> Option<&Error> {
        Some(self)
    }
}

/// The transaction options a root or a scope carries: the record a
/// transaction resolves once and every attempt of it observes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransactionOptions {
    isolation: IsolationLevel,
    concurrency_preference: Concurrency,
    retry_policy: RetryPolicy,
}

impl Default for TransactionOptions {
    /// Core's built-in record.
    fn default() -> Self {
        Self {
            isolation: IsolationLevel::ReadCommitted,
            concurrency_preference: Concurrency::Optimistic,
            retry_policy: RetryPolicy::default(),
        }
    }
}

impl TransactionOptions {
    #[must_use]
    pub fn isolation(&self) -> IsolationLevel {
        self.isolation
    }

    /// The strategy a writable transaction prefers, which each entity
    /// takes where its version source allows.
    #[must_use]
    pub fn concurrency_preference(&self) -> Concurrency {
        self.concurrency_preference
    }

    /// The strategy a transaction in `access` mode prefers, which a read-only
    /// one has none of.
    fn preference_in(&self, access: AccessMode) -> Option<Concurrency> {
        match access {
            AccessMode::ReadOnly => None,
            AccessMode::ReadWrite => Some(self.concurrency_preference),
        }
    }

    #[must_use]
    pub fn retry_policy(&self) -> RetryPolicy {
        self.retry_policy
    }

    #[doc(hidden)]
    #[must_use]
    pub fn with_isolation(self, isolation: IsolationLevel) -> Self {
        Self { isolation, ..self }
    }

    #[doc(hidden)]
    #[must_use]
    pub fn with_concurrency_preference(self, concurrency_preference: Concurrency) -> Self {
        Self {
            concurrency_preference,
            ..self
        }
    }

    #[doc(hidden)]
    #[must_use]
    pub fn with_retry_policy(self, retry_policy: RetryPolicy) -> Self {
        Self {
            retry_policy,
            ..self
        }
    }
}

#[cfg(test)]
mod tests;
