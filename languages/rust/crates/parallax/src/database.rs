//! The database root, the scopes it gives work, and the transactions a scope
//! runs.

use std::any::TypeId;
use std::cell::Cell;
use std::fmt;
use std::future::{Future, IntoFuture, poll_fn};
use std::pin::{Pin, pin};
use std::sync::Arc;

use parallax_core::{
    AccessMode, AdoptedSelection, Binding, Clock, Concurrency, DatabaseAdapter,
    DatabaseAuthorization, DomainModel, Edition, EntityIdentity, EntityMetadata, Error, ErrorKind,
    ExecutionAuthority, FetchedGraph, IsolationLevel, LifecycleProvider, ModelSelection, Origin,
    ReadPlan, ReadPolicy, ReadPurpose, RetryPolicy, Runtime, StandaloneRead, StreamRead, TaskId,
    Timestamp, TransactionError, TxnAttempt, TxnOptions, entity_named,
};

use crate::Pending;
use crate::entity::Entity;
use crate::publication::ServingModel;
use crate::read::sealed::ReadSource;
use crate::read::{Query, ReadOperation};
use crate::snapshot::Publisher;
use crate::stream::{SnapshotStream, StreamReadSource};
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

/// What a root holds: its runtime, the options a scope's transactions
/// resolve, and the policy a scope's reads request.
#[derive(Clone)]
struct DatabaseRoot {
    runtime: Arc<Runtime<StructIndex>>,
    options: TxnOptions,
    read_policy: ReadPolicy,
}

impl DatabaseRoot {
    fn with(&self, change: impl FnOnce(TxnOptions) -> TxnOptions) -> Self {
        Self {
            runtime: Arc::clone(&self.runtime),
            options: change(self.options.clone()),
            read_policy: self.read_policy,
        }
    }

    fn with_read_policy(&self, policy: ReadPolicy) -> Result<Self, Error> {
        Ok(Self {
            read_policy: self.runtime.declared_routes().require_route_for(policy)?,
            ..self.clone()
        })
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
    lifecycle_providers: Vec<Box<dyn LifecycleProvider>>,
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
            lifecycle_providers: Vec::new(),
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
            lifecycle_providers: Vec::new(),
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

    /// A scope whose work runs for `subject` as `authorization`, the role the
    /// adapter's own type names, starting from this root's options. Every
    /// transaction attempt and standalone read takes the role on the
    /// connection it leases, and the connection gives it up before other work
    /// has it. Deriving the scope acquires no connection.
    ///
    /// # Errors
    ///
    /// A [`ErrorKind::Usage`] error coded `principal-invalid` for an empty
    /// subject, one that starts `db-login:`, and another adapter's
    /// authorization. Work the server refuses the role for fails as
    /// [`ErrorKind::Unavailable`], coded `authorization-failed`.
    pub fn using_principal(
        &self,
        subject: &str,
        authorization: impl Into<DatabaseAuthorization>,
    ) -> Result<ScopedDatabase, Error> {
        let authority = self
            .0
            .runtime
            .principal_authority(subject, authorization.into())?;
        Ok(ScopedDatabase(ExecutionScope {
            root: self.0.clone(),
            authority,
        }))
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

    /// This root with the policy its scopes' reads and read-only transactions
    /// request: by default [`ReadPolicy::ReaderOnly`] where the adapter has a
    /// reader, and [`ReadPolicy::WriterOnly`] otherwise.
    ///
    /// # Errors
    ///
    /// A [`ErrorKind::Usage`] error coded `read-route-undeclared` for a policy
    /// that requests a reader the adapter does not have.
    pub fn with_read_policy(&self, policy: ReadPolicy) -> Result<Self, Error> {
        self.0.with_read_policy(policy).map(Self)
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

    /// Adds a provider observing the root, beside those added before it. Each
    /// event reaches their handlers in the order the providers were added.
    ///
    /// The provider is offered the root's connection pools as it opens.
    /// Awaiting the request fails with a [`ErrorKind::Usage`] error coded
    /// `lifecycle-provider-failed` where
    /// [`observe_pool`](LifecycleProvider::observe_pool) does.
    pub fn add_lifecycle_provider(mut self, provider: impl LifecycleProvider) -> Self {
        self.lifecycle_providers.push(Box::new(provider));
        self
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
                self.lifecycle_providers,
            )
            .await?;
            Ok(Database(DatabaseRoot {
                read_policy: runtime.declared_routes().default_read_policy(),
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
            .field("read_policy", &self.0.read_policy)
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
            .field("read_policy", &self.0.root.read_policy)
            .finish()
    }
}

impl ReadSource for ScopedDatabase {
    fn refuse_reentry(&self) -> Result<(), Error> {
        self.0.root.runtime.refuse_reentry()
    }

    fn begin_read(&self) -> Result<ReadOperation<'_>, Error> {
        self.standalone_read().map(ReadOperation::Standalone)
    }
}

/// What each transaction context holds: its root's runtime, and the
/// attempt it is. Public only so that the read trait's hidden items can
/// name it; the module is private.
pub struct Txn {
    runtime: Arc<Runtime<StructIndex>>,
    attempt: TxnAttempt<StructIndex>,
}

impl Txn {
    /// The selection the attempt adopted, which every read and write of the
    /// attempt runs under.
    pub(crate) fn adopted_selection(&self) -> &AdoptedSelection<StructIndex> {
        self.attempt.adopted_selection()
    }

    /// Runs `plan` on the attempt's connection, publishing as `publish` does.
    pub(crate) async fn read<T>(
        &self,
        plan: &ReadPlan,
        purpose: ReadPurpose,
        publish: impl FnOnce(FetchedGraph, Origin) -> Result<T, Error>,
    ) -> Result<T, Error> {
        self.attempt
            .read(&self.runtime, plan, purpose, publish)
            .await
    }

    /// The stream of what `plan` reads in pages of `size` roots, for `purpose`,
    /// on the attempt's connection, and the plan of its first page.
    pub(crate) fn stream(
        &self,
        plan: ReadPlan,
        size: u64,
        purpose: ReadPurpose,
    ) -> Result<(StreamRead<'_, StructIndex>, ReadPlan), Error> {
        self.attempt.stream(&self.runtime, plan, size, purpose)
    }

    /// What publishes the objects the attempt reads or inserts.
    pub(crate) fn publisher(&self) -> Publisher<'_> {
        Publisher {
            root: self.runtime.id(),
            selection: self.adopted_selection().selection(),
        }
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

    fn txn(&self) -> &Txn;

    fn into_txn(self) -> Txn;
}

impl Context for TxnContext {
    const ACCESS: AccessMode = AccessMode::ReadWrite;

    fn new(txn: Txn) -> Self {
        Self(txn)
    }

    fn txn(&self) -> &Txn {
        &self.0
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

    fn txn(&self) -> &Txn {
        &self.0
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

    /// What publishes the objects this attempt inserts.
    pub(crate) fn publisher(&self) -> Publisher<'_> {
        self.0.publisher()
    }

    /// `failure` reporting this attempt's edition, unless it already
    /// reports one.
    pub(crate) fn stamped(&self, failure: Error) -> Error {
        self.0.adopted_selection().stamped(failure)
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

impl<C: Context> ReadSource for C {
    fn refuse_reentry(&self) -> Result<(), Error> {
        let txn = self.txn();
        txn.runtime
            .refuse_reentry()
            .map_err(|refusal| txn.adopted_selection().stamped(refusal))
    }

    fn begin_read(&self) -> Result<ReadOperation<'_>, Error> {
        self.refuse_reentry()?;
        Ok(ReadOperation::Transaction(self.txn()))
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

/// Runs `transaction`, refusing it inside a lifecycle callback of its own
/// Database, and then when its task already runs one: a
/// transaction nested on the same task is polled inside its parent's poll,
/// while another task polled there, as by a `LocalSet`, has an identity of
/// its own. Each poll names its task afresh, since a `Send` transaction may
/// move to another task between polls. The caller pins the transaction, so
/// the application's future holds it once.
async fn refusing_reentry_and_nesting<T, E: TransactionError>(
    runtime: &Runtime<StructIndex>,
    mut transaction: Pin<&mut impl Future<Output = Result<T, E>>>,
) -> Result<T, E> {
    runtime.refuse_reentry()?;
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

    /// This scope with the policy its reads and read-only transactions
    /// request.
    ///
    /// # Errors
    ///
    /// As [`Database::with_read_policy`].
    pub fn with_read_policy(&self, policy: ReadPolicy) -> Result<Self, Error> {
        Ok(Self(ExecutionScope {
            root: self.0.root.with_read_policy(policy)?,
            authority: self.0.authority.clone(),
        }))
    }

    /// One read operation of this scope, adopting the selection the root
    /// serves now.
    pub(crate) fn standalone_read(&self) -> Result<StandaloneRead<StructIndex>, Error> {
        let ExecutionScope { root, authority } = &self.0;
        StandaloneRead::begin(&root.runtime, authority, root.read_policy)
    }

    /// The roots `query` selects, delivered page by page as
    /// [`Readable::stream`](crate::Readable::stream) delivers them, by a
    /// stream that owns a clone of this scope: it can be returned, stored
    /// or moved into a task. Each page leases a connection and releases it
    /// before the page's first root is handed out, so the stream holds none
    /// between pages.
    pub fn stream<Q: Query + 'static>(&self, query: Q) -> SnapshotStream<'static, Q::Target> {
        SnapshotStream::new(StreamReadSource::Scope(self.clone()), query)
    }

    /// Runs `work` in a writable transaction on the writer, which commits when
    /// `work` returns `Ok` and the attempt is still healthy. A conflict may run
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
        refusing_reentry_and_nesting(&self.0.root.runtime, pin!(self.run_txn(work))).await
    }

    /// Runs `work` in a read-only transaction, on the route the scope's read
    /// policy requests. Under [`ReadPolicy::ReaderPreferred`] it runs on the
    /// writer at an isolation level the reader begins no transaction at.
    ///
    /// # Errors
    ///
    /// As [`ScopedDatabase::transact`], and a [`ErrorKind::Usage`] error coded
    /// `reader-isolation-unsupported` under [`ReadPolicy::ReaderOnly`] at an
    /// isolation level the reader begins no transaction at.
    pub async fn read_only<E, T>(
        &self,
        work: impl AsyncFn(&ReadOnlyTxnContext) -> Result<T, E>,
    ) -> Result<T, E>
    where
        E: TransactionError,
    {
        refusing_reentry_and_nesting(&self.0.root.runtime, pin!(self.run_txn(work))).await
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
            .run_txn(
                authority,
                C::ACCESS,
                root.read_policy,
                &root.options,
                |attempt| async move {
                    let context = C::new(Txn {
                        runtime: Arc::clone(runtime),
                        attempt,
                    });
                    let returned = work(&context).await;
                    (context.into_txn().attempt, returned)
                },
            )
            .await
    }
}
