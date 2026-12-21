//! The database root, the scopes it gives work, and the transactions a scope
//! runs.

use std::any::TypeId;
use std::cell::Cell;
use std::fmt;
use std::future::{Future, IntoFuture, poll_fn};
use std::pin::{Pin, pin};
use std::sync::Arc;

use parallax_core::{
    AccessMode, AdoptedSelection, Binding, Clock, Concurrency, DatabaseAdapter, DomainModel,
    Edition, EntityIdentity, EntityMetadata, Error, ErrorKind, ExecutionAuthority, IsolationLevel,
    ModelSelection, OperationRouting, Origin, ReadPlan, RetryPolicy, Runtime, TaskId, Timestamp,
    TransactionError, TxnAttempt, TxnOptions, entity_named,
};

use crate::Pending;
use crate::entity::Entity;
use crate::publication::ServingModel;
use crate::read::Query;
use crate::read::sealed::{PendingFetch, ReadSource};
use crate::stream::{SnapshotStream, Source};
use crate::typed_model::{StructIndex, TypedModel};

/// The entity a request names: the one a derived struct declares, which the
/// model must serve through that struct, or the one a canonical name spells.
pub(crate) enum EntityReference {
    Typed(TypeId, EntityIdentity),
    Named(String),
}

impl EntityReference {
    /// The entity `T` declares.
    pub(crate) fn of<T: Entity>() -> Self {
        Self::Typed(TypeId::of::<T>(), T::IDENTITY)
    }

    /// The entity of `selection`'s model the reference names.
    pub(crate) fn resolve(
        self,
        selection: &ModelSelection<StructIndex>,
    ) -> Result<EntityMetadata<'_>, Error> {
        match self {
            Self::Typed(type_id, identity) => selection
                .extension()
                .entity(type_id)
                .map(|entity| selection.model().entity_by_id(entity))
                .ok_or_else(|| {
                    Error::new(
                        ErrorKind::Usage,
                        "entity-type-not-in-model",
                        format!(
                            "the database's model does not serve {identity} through this struct"
                        ),
                    )
                }),
            Self::Named(name) => entity_named(selection.model(), &name),
        }
    }
}

/// The statement cache's capacity when the request sets none.
const STATEMENT_CACHE_CAPACITY: usize = 1024;

mod sealed {
    pub trait Sealed {}
}

/// A model a database root serves: a [`TypedModel`], which offers Typed and
/// Wire access, or a descriptor's [`DomainModel`], which offers Wire access.
pub trait RootModel: sealed::Sealed {
    #[doc(hidden)]
    fn into_parts(self) -> (DomainModel, StructIndex);
}

impl sealed::Sealed for TypedModel {}
impl sealed::Sealed for DomainModel {}

impl RootModel for TypedModel {
    fn into_parts(self) -> (DomainModel, StructIndex) {
        self.into_parts()
    }
}

impl RootModel for DomainModel {
    fn into_parts(self) -> (DomainModel, StructIndex) {
        (self, StructIndex::default())
    }
}

/// What a root holds: its runtime, and the options a scope's transactions
/// resolve.
#[derive(Clone)]
struct DatabaseRoot {
    runtime: Arc<Runtime<StructIndex>>,
    options: TxnOptions,
}

impl DatabaseRoot {
    fn with(&self, change: impl FnOnce(TxnOptions) -> TxnOptions) -> Self {
        Self {
            runtime: Arc::clone(&self.runtime),
            options: change(self.options.clone()),
        }
    }
}

/// What a scope holds: the root it was derived from, with the scope's own
/// options, and the authority its work runs under.
#[derive(Clone)]
struct ExecutionScope {
    root: DatabaseRoot,
    authority: ExecutionAuthority,
}

impl ExecutionScope {
    fn with(&self, change: impl FnOnce(TxnOptions) -> TxnOptions) -> Self {
        Self {
            root: self.root.with(change),
            authority: self.authority.clone(),
        }
    }
}

/// The database root: one open adapter serving the model selection of its
/// Serving Model. It cannot read or write until work is given an identity.
#[derive(Clone)]
pub struct Database(DatabaseRoot);

/// A root not yet opened, which awaiting opens. Its settings chain on it
/// before the await, and nothing runs and nothing is refused before then.
#[must_use = "a root opens only when the request is awaited"]
pub struct Connect<A, M> {
    adapter: A,
    served: Served<M>,
    statement_cache_capacity: usize,
    clock: Box<dyn Clock>,
}

/// What a root opened by [`Connect`] serves.
enum Served<M> {
    /// A model and its binding, prepared when the request is awaited.
    Static { model: M, binding: Binding },
    /// The Serving Model a publisher holds.
    Published(Arc<parallax_core::ServingModel<StructIndex>>),
}

impl Database {
    /// The request opening a root that serves `model`, placed through
    /// `binding`, on `adapter`. Awaiting it prepares the model under a new
    /// edition `static-<n>`, then opens the adapter.
    ///
    /// Awaiting it fails, before anything is acquired, with a
    /// [`ErrorKind::Usage`] error when the binding does not place the whole
    /// model, for a statement cache capacity of zero, and coded
    /// `connect-backend-mismatch` when the binding is for another backend
    /// than the adapter's; and with the adapter's failure to open.
    pub fn connect<A: DatabaseAdapter, M: RootModel>(
        adapter: A,
        model: M,
        binding: impl Into<Binding>,
    ) -> Connect<A, M> {
        Connect {
            adapter,
            served: Served::Static {
                model,
                binding: binding.into(),
            },
            statement_cache_capacity: STATEMENT_CACHE_CAPACITY,
            clock: Box::new(Timestamp::now),
        }
    }

    /// The request opening a root on `adapter` that serves whichever
    /// selection `serving_model` holds, each with the binding it was
    /// prepared under: each read, stream and transaction attempt adopts the
    /// selection held as it starts.
    ///
    /// Awaiting it fails, before anything is acquired, with a
    /// [`ErrorKind::Usage`] error for a statement cache capacity of zero,
    /// and coded `connect-backend-mismatch` when the selection held is
    /// prepared for another backend than the adapter's; and with the
    /// adapter's failure to open.
    pub fn connect_serving_model<A: DatabaseAdapter, M: RootModel>(
        adapter: A,
        serving_model: &ServingModel<M>,
    ) -> Connect<A, M> {
        Connect {
            adapter,
            served: Served::Published(serving_model.held()),
            statement_cache_capacity: STATEMENT_CACHE_CAPACITY,
            clock: Box::new(Timestamp::now),
        }
    }

    /// A scope whose work runs as the endpoint's own login, starting from
    /// this root's options. Deriving it acquires no connection.
    #[must_use]
    pub fn using_database_login(&self) -> ScopedDatabase {
        ScopedDatabase(ExecutionScope {
            root: self.0.clone(),
            authority: self.0.runtime.database_login_authority(),
        })
    }

    /// This root with the isolation level its scopes' transactions begin at.
    #[must_use]
    pub fn with_isolation(&self, isolation: IsolationLevel) -> Self {
        Self(self.0.with(|options| options.with_isolation(isolation)))
    }

    /// This root with the concurrency preference its scopes' writable
    /// transactions take.
    #[must_use]
    pub fn with_concurrency_preference(&self, preference: Concurrency) -> Self {
        Self(
            self.0
                .with(|options| options.with_concurrency_preference(preference)),
        )
    }

    /// This root with the retry policy its scopes' transactions run under.
    #[must_use]
    pub fn with_retry_policy(&self, retry_policy: RetryPolicy) -> Self {
        Self(
            self.0
                .with(|options| options.with_retry_policy(retry_policy)),
        )
    }
}

impl<A, M> Connect<A, M> {
    /// How many rendered statements the root keeps for each model selection
    /// its operations adopt, and how many prepared statements each
    /// connection keeps; 1024 by default.
    pub fn statement_cache_capacity(self, capacity: usize) -> Self {
        Self {
            statement_cache_capacity: capacity,
            ..self
        }
    }

    /// The clock the root's transaction attempts read their Transaction
    /// Instants from; the system clock by default.
    pub fn clock(self, clock: impl Clock) -> Self {
        Self {
            clock: Box::new(clock),
            ..self
        }
    }
}

impl<A: DatabaseAdapter + 'static, M: RootModel + Send + 'static> IntoFuture for Connect<A, M> {
    type Output = Result<Database, Error>;
    type IntoFuture = Pending<'static, Database>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(async move {
            let serving_model = match self.served {
                Served::Static { model, binding } => {
                    let (model, structs) = model.into_parts();
                    Arc::new(parallax_core::ServingModel::new(
                        ModelSelection::prepare_static(model, &binding, structs)?,
                    ))
                }
                Served::Published(serving_model) => serving_model,
            };
            let runtime = Runtime::open(
                &self.adapter,
                serving_model,
                self.statement_cache_capacity,
                self.clock,
            )
            .await?;
            Ok(Database(DatabaseRoot {
                runtime: Arc::new(runtime),
                options: TxnOptions::default(),
            }))
        })
    }
}

impl fmt::Debug for Database {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Database")
            .field("runtime", &self.0.runtime)
            .field("options", &self.0.options)
            .finish()
    }
}

/// A root's work under one identity: it reads, and runs transactions.
#[derive(Clone)]
pub struct ScopedDatabase(ExecutionScope);

impl fmt::Debug for ScopedDatabase {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ScopedDatabase")
            .field("authority", &self.0.authority)
            .field("runtime", &self.0.root.runtime)
            .field("options", &self.0.root.options)
            .finish()
    }
}

impl ReadSource for ScopedDatabase {
    fn runtime(&self) -> &Runtime<StructIndex> {
        &self.0.root.runtime
    }

    /// The selection the root serves now.
    fn adopt(&self) -> Arc<AdoptedSelection<StructIndex>> {
        self.0.root.runtime.adopt()
    }

    fn fetch<'a>(
        &'a self,
        plan: &'a ReadPlan,
        adopted: &'a AdoptedSelection<StructIndex>,
    ) -> PendingFetch<'a> {
        Box::pin(async move {
            let leased = OperationRouting::new(&self.0.authority)
                .acquire(None)
                .await?;
            let fetched = self
                .0
                .root
                .runtime
                .read(leased.connection(), plan, None, adopted)
                .await;
            leased.release();
            fetched.map(|fetched| (fetched, Origin::Standalone))
        })
    }

    fn stream_source(&self) -> Source<'_> {
        Source::Scope(self.clone())
    }
}

/// What each transaction context holds: its root's runtime, and the
/// attempt it is.
struct Txn {
    runtime: Arc<Runtime<StructIndex>>,
    attempt: TxnAttempt<StructIndex>,
}

impl Txn {
    /// The selection the attempt adopted, which every read of the attempt
    /// runs under.
    fn adopt(&self) -> Arc<AdoptedSelection<StructIndex>> {
        Arc::clone(self.attempt.adopted())
    }

    /// Runs `plan` on the attempt, under the selection it adopted, which is
    /// the one [`Self::adopt`] hands out.
    fn fetch<'a>(&'a self, plan: &'a ReadPlan) -> PendingFetch<'a> {
        Box::pin(self.attempt.read(&self.runtime, plan))
    }
}

/// One attempt of a writable transaction, which the closure `transact` runs
/// is handed.
pub struct TxnContext(Txn);

/// One attempt of a read-only transaction, which the closure `read_only`
/// runs is handed. It has no write verb.
pub struct ReadOnlyTxnContext(Txn);

/// The options a read-only transaction resolved, which hold no concurrency
/// preference.
#[derive(Debug, Clone, Copy)]
pub struct ReadOnlyTxnOptions<'t>(&'t TxnOptions);

impl ReadOnlyTxnOptions<'_> {
    #[must_use]
    pub fn isolation(&self) -> IsolationLevel {
        self.0.isolation()
    }

    #[must_use]
    pub fn retry_policy(&self) -> RetryPolicy {
        self.0.retry_policy()
    }
}

/// A context the attempt runner hands a closure.
trait Context: Sync {
    const ACCESS: AccessMode;

    fn new(txn: Txn) -> Self;

    fn into_txn(self) -> Txn;
}

impl Context for TxnContext {
    const ACCESS: AccessMode = AccessMode::ReadWrite;

    fn new(txn: Txn) -> Self {
        Self(txn)
    }

    fn into_txn(self) -> Txn {
        self.0
    }
}

impl Context for ReadOnlyTxnContext {
    const ACCESS: AccessMode = AccessMode::ReadOnly;

    fn new(txn: Txn) -> Self {
        Self(txn)
    }

    fn into_txn(self) -> Txn {
        self.0
    }
}

impl TxnContext {
    /// The options this transaction resolved, which each of its attempts
    /// observes.
    #[must_use]
    pub fn options(&self) -> &TxnOptions {
        self.0.attempt.options()
    }

    /// The edition of the model selection this attempt adopted, which
    /// every read and write of the attempt runs under and each failure it
    /// hands out reports.
    #[must_use]
    pub fn edition(&self) -> &Edition {
        self.0.attempt.edition()
    }

    pub(crate) fn attempt(&self) -> &TxnAttempt<StructIndex> {
        &self.0.attempt
    }

    pub(crate) fn runtime(&self) -> &Runtime<StructIndex> {
        &self.0.runtime
    }

    /// `failure` reporting this attempt's edition, unless it already
    /// reports one.
    pub(crate) fn stamped(&self, failure: Error) -> Error {
        self.0.attempt.adopted().stamped(failure)
    }
}

impl ReadOnlyTxnContext {
    /// The options this transaction resolved, which each of its attempts
    /// observes.
    #[must_use]
    pub fn options(&self) -> ReadOnlyTxnOptions<'_> {
        ReadOnlyTxnOptions(self.0.attempt.options())
    }

    /// The edition of the model selection this attempt adopted, as
    /// [`TxnContext::edition`] reports it.
    #[must_use]
    pub fn edition(&self) -> &Edition {
        self.0.attempt.edition()
    }
}

impl ReadSource for TxnContext {
    fn runtime(&self) -> &Runtime<StructIndex> {
        &self.0.runtime
    }

    fn adopt(&self) -> Arc<AdoptedSelection<StructIndex>> {
        self.0.adopt()
    }

    fn fetch<'a>(
        &'a self,
        plan: &'a ReadPlan,
        _: &'a AdoptedSelection<StructIndex>,
    ) -> PendingFetch<'a> {
        self.0.fetch(plan)
    }
}

impl ReadSource for ReadOnlyTxnContext {
    fn runtime(&self) -> &Runtime<StructIndex> {
        &self.0.runtime
    }

    fn adopt(&self) -> Arc<AdoptedSelection<StructIndex>> {
        self.0.adopt()
    }

    fn fetch<'a>(
        &'a self,
        plan: &'a ReadPlan,
        _: &'a AdoptedSelection<StructIndex>,
    ) -> PendingFetch<'a> {
        self.0.fetch(plan)
    }
}

/// What polls a transaction: a task the adapter names, or a poll outside any
/// task, which stands for every such poll on its thread.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Poller {
    Task(TaskId),
    Untasked,
}

thread_local! {
    /// What is polling a transaction on this thread, if anything is.
    static POLLING: Cell<Option<Poller>> = const { Cell::new(None) };
}

/// Marks `poller`'s transaction as polled on this thread for one poll.
struct Polling(Option<Poller>);

impl Polling {
    fn enter(poller: Poller) -> Self {
        Self(POLLING.replace(Some(poller)))
    }
}

impl Drop for Polling {
    fn drop(&mut self) {
        POLLING.set(self.0);
    }
}

/// Runs `transaction`, refusing it when its task already runs one: a
/// transaction nested on the same task is polled inside its parent's poll,
/// while another task polled there, as by a `LocalSet`, has an identity of
/// its own. Each poll names its task afresh, since a `Send` transaction may
/// move to another task between polls. The caller pins the transaction, so
/// the application's future holds it once.
async fn exclusive<T, E: TransactionError>(
    runtime: &Runtime<StructIndex>,
    mut transaction: Pin<&mut impl Future<Output = Result<T, E>>>,
) -> Result<T, E> {
    let poller = || {
        runtime
            .current_task()
            .map_or(Poller::Untasked, Poller::Task)
    };
    if POLLING.get() == Some(poller()) {
        return Err(Error::new(
            ErrorKind::Usage,
            "transaction-nested",
            "a transaction cannot begin inside another on the same task: take its context instead",
        )
        .into());
    }
    poll_fn(|context| {
        let _polling = Polling::enter(poller());
        transaction.as_mut().poll(context)
    })
    .await
}

impl ScopedDatabase {
    /// This scope with the isolation level its transactions begin at.
    #[must_use]
    pub fn with_isolation(&self, isolation: IsolationLevel) -> Self {
        Self(self.0.with(|options| options.with_isolation(isolation)))
    }

    /// This scope with the concurrency preference its writable transactions
    /// take.
    #[must_use]
    pub fn with_concurrency_preference(&self, preference: Concurrency) -> Self {
        Self(
            self.0
                .with(|options| options.with_concurrency_preference(preference)),
        )
    }

    /// This scope with the retry policy its transactions run under.
    #[must_use]
    pub fn with_retry_policy(&self, retry_policy: RetryPolicy) -> Self {
        Self(
            self.0
                .with(|options| options.with_retry_policy(retry_policy)),
        )
    }

    /// The roots `query` selects, delivered page by page as
    /// [`Readable::stream`](crate::Readable::stream) delivers them, by a
    /// stream that owns a clone of this scope: it can be returned, stored
    /// or moved into a task. Each page leases a connection and releases it
    /// before the page's first root is handed out, so the stream holds none
    /// between pages.
    pub fn stream<Q: Query + 'static>(&self, query: Q) -> SnapshotStream<'static, Q::Target> {
        SnapshotStream::new(Source::Scope(self.clone()), query)
    }

    /// Runs `work` in a writable transaction, which commits when `work`
    /// returns `Ok` and the attempt is still healthy. A conflict may run
    /// `work` again under the scope's retry policy if `work` propagates
    /// that failure or returns `Ok`. Returning a different error ends the
    /// invocation (see [`TransactionError`]).
    ///
    /// # Errors
    ///
    /// What `work` returned, a failure to begin or commit, the failure that
    /// doomed the last attempt, and a [`ErrorKind::Usage`] error when the
    /// task already runs a transaction.
    pub async fn transact<E, T>(
        &self,
        work: impl AsyncFn(&TxnContext) -> Result<T, E>,
    ) -> Result<T, E>
    where
        E: TransactionError,
    {
        exclusive(&self.0.root.runtime, pin!(self.run_txn(work))).await
    }

    /// Runs `work` in a read-only transaction.
    ///
    /// # Errors
    ///
    /// As [`ScopedDatabase::transact`].
    pub async fn read_only<E, T>(
        &self,
        work: impl AsyncFn(&ReadOnlyTxnContext) -> Result<T, E>,
    ) -> Result<T, E>
    where
        E: TransactionError,
    {
        exclusive(&self.0.root.runtime, pin!(self.run_txn(work))).await
    }

    /// Runs every attempt of a transaction in the context's access mode at
    /// the scope's options, handing each attempt's context to `work`.
    async fn run_txn<C: Context, T, E: TransactionError>(
        &self,
        work: impl AsyncFn(&C) -> Result<T, E>,
    ) -> Result<T, E> {
        let ExecutionScope { root, authority } = &self.0;
        let (runtime, work) = (&root.runtime, &work);
        runtime
            .run_txn(authority, C::ACCESS, &root.options, |attempt| async move {
                let context = C::new(Txn {
                    runtime: Arc::clone(runtime),
                    attempt,
                });
                let returned = work(&context).await;
                (context.into_txn().attempt, returned)
            })
            .await
    }
}
