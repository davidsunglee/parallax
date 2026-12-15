//! The database root, the scopes it gives work, and the transactions a scope
//! runs.

use std::any::TypeId;
use std::cell::Cell;
use std::fmt;
use std::future::{Future, poll_fn};
use std::pin::pin;
use std::sync::Arc;

use parallax_core::{
    AccessMode, Binding, Clock, Concurrency, DatabaseAdapter, DomainModel, Edition, EntityId,
    EntityIdentity, EntityMetadata, Error, ErrorKind, IsolationLevel, Origin, ReadPlan,
    RetryPolicy, RootId, Runtime, TaskId, Timestamp, TransactionError, TxnAttempt, TxnOptions,
    entity_named,
};

use crate::entity::Entity;

use crate::read::Query;
use crate::read::sealed::{Fetching, ReadSource};
use crate::stream::{SnapshotStream, Source};
use crate::typed_model::{Decoder, TypedModel, Types};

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

    /// The entity of `root`'s model the reference names.
    pub(crate) fn resolve(self, root: &Root) -> Result<EntityMetadata<'_>, Error> {
        match self {
            Self::Typed(type_id, identity) => root
                .types
                .entities
                .get(&type_id)
                .map(|&entity| root.model().entity_by_id(entity))
                .ok_or_else(|| {
                    Error::new(
                        ErrorKind::Usage,
                        "entity-type-not-in-model",
                        format!(
                            "the database's model does not serve {identity} through this struct"
                        ),
                    )
                }),
            Self::Named(name) => entity_named(root.model(), &name),
        }
    }
}

/// The statement cache's capacity when the builder sets none.
const STATEMENT_CACHE_CAPACITY: usize = 1024;

/// What a root owns: its runtime, and the entity each derived struct of a
/// Typed model declares. Public only so that the read and write traits'
/// hidden items can name it; the module is private.
pub struct Root {
    runtime: Runtime,
    types: Types,
}

impl Root {
    pub(crate) fn runtime(&self) -> &Runtime {
        &self.runtime
    }

    pub(crate) fn id(&self) -> RootId {
        self.runtime.id()
    }

    pub(crate) fn model(&self) -> &DomainModel {
        self.runtime.model()
    }

    pub(crate) fn edition(&self) -> Edition {
        self.runtime.edition()
    }

    /// What decodes `entity`'s rows into the struct the model serves it
    /// through. Only a typed root reads into structs, and its model holds
    /// only entities a registered struct declares.
    pub(crate) fn decoder(&self, entity: EntityId) -> Decoder {
        self.types.decoders[&entity]
    }
}

mod sealed {
    pub trait Sealed {}
}

/// A model a database root serves: a [`TypedModel`], which offers Typed and
/// Wire access, or a descriptor's [`DomainModel`], which offers Wire access.
pub trait RootModel: sealed::Sealed {
    #[doc(hidden)]
    fn into_parts(self) -> (DomainModel, Types);
}

impl sealed::Sealed for TypedModel {}
impl sealed::Sealed for DomainModel {}

impl RootModel for TypedModel {
    fn into_parts(self) -> (DomainModel, Types) {
        self.into_parts()
    }
}

impl RootModel for DomainModel {
    fn into_parts(self) -> (DomainModel, Types) {
        (self, Types::default())
    }
}

/// What the root and each scope hold: the root, and the options their
/// transactions resolve.
#[derive(Clone)]
struct Handle {
    root: Arc<Root>,
    options: TxnOptions,
}

impl Handle {
    fn with(&self, change: impl FnOnce(TxnOptions) -> TxnOptions) -> Self {
        Self {
            root: Arc::clone(&self.root),
            options: change(self.options.clone()),
        }
    }

    fn debug(&self, name: &str, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct(name)
            .field("runtime", &self.root.runtime)
            .field("options", &self.options)
            .finish()
    }
}

/// The database root: one open adapter serving one model edition through
/// one binding. It cannot read or write until work is given an identity.
#[derive(Clone)]
pub struct Database(Handle);

/// Connects a [`Database`] with options beyond the defaults.
#[must_use = "a builder connects nothing until `connect` is awaited"]
pub struct DatabaseBuilder<A, M> {
    adapter: A,
    model: M,
    binding: Binding,
    statement_cache_capacity: usize,
    clock: Box<dyn Clock>,
}

impl Database {
    /// Places the model's tables through `binding`, then opens `adapter`.
    ///
    /// # Errors
    ///
    /// A [`ErrorKind::Usage`] error when the binding does not place the
    /// whole model, before anything is acquired, and the adapter's failure
    /// to open.
    pub async fn connect<A: DatabaseAdapter, M: RootModel>(
        adapter: A,
        model: M,
        binding: impl Into<Binding>,
    ) -> Result<Self, Error> {
        Self::builder(adapter, model, binding).connect().await
    }

    pub fn builder<A: DatabaseAdapter, M: RootModel>(
        adapter: A,
        model: M,
        binding: impl Into<Binding>,
    ) -> DatabaseBuilder<A, M> {
        DatabaseBuilder {
            adapter,
            model,
            binding: binding.into(),
            statement_cache_capacity: STATEMENT_CACHE_CAPACITY,
            clock: Box::new(Timestamp::now),
        }
    }

    /// A scope whose work runs as the endpoint's own login, starting from
    /// this root's options.
    #[must_use]
    pub fn using_database_login(&self) -> ScopedDatabase {
        ScopedDatabase(self.0.clone())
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

impl<A: DatabaseAdapter, M: RootModel> DatabaseBuilder<A, M> {
    /// How many rendered statements the root keeps, and how many prepared
    /// statements each connection keeps; 1024 by default.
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

    /// Places the model's tables, then opens the adapter.
    ///
    /// # Errors
    ///
    /// As [`Database::connect`], and a [`ErrorKind::Usage`] error for a
    /// capacity of zero.
    pub async fn connect(self) -> Result<Database, Error> {
        let (model, types) = self.model.into_parts();
        let runtime = Runtime::open(
            &self.adapter,
            model,
            &self.binding,
            self.statement_cache_capacity,
            self.clock,
        )
        .await?;
        Ok(Database(Handle {
            root: Arc::new(Root { runtime, types }),
            options: TxnOptions::default(),
        }))
    }
}

impl fmt::Debug for Database {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.debug("Database", formatter)
    }
}

/// A root's work under one identity: it reads, and runs transactions.
#[derive(Clone)]
pub struct ScopedDatabase(Handle);

impl fmt::Debug for ScopedDatabase {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.debug("ScopedDatabase", formatter)
    }
}

impl ReadSource for ScopedDatabase {
    fn root(&self) -> &Root {
        &self.0.root
    }

    fn fetch<'a>(&'a self, plan: &'a ReadPlan) -> Fetching<'a> {
        Box::pin(async move {
            let runtime = &self.0.root.runtime;
            let connection = runtime.acquire().await?;
            let fetched = runtime.read(&*connection, plan, None).await;
            connection.release();
            fetched.map(|fetched| (fetched, Origin::Standalone))
        })
    }

    fn stream_source(&self) -> Source<'_> {
        Source::Scope(self.clone())
    }
}

/// What each transaction context holds: its root, and the attempt it is.
struct Txn {
    root: Arc<Root>,
    attempt: TxnAttempt,
}

impl Txn {
    fn fetch<'a>(&'a self, plan: &'a ReadPlan) -> Fetching<'a> {
        Box::pin(self.attempt.read(&self.root.runtime, plan))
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

    pub(crate) fn attempt(&self) -> &TxnAttempt {
        &self.0.attempt
    }
}

impl ReadOnlyTxnContext {
    /// The options this transaction resolved, which each of its attempts
    /// observes.
    #[must_use]
    pub fn options(&self) -> ReadOnlyTxnOptions<'_> {
        ReadOnlyTxnOptions(self.0.attempt.options())
    }
}

impl ReadSource for TxnContext {
    fn root(&self) -> &Root {
        &self.0.root
    }

    fn fetch<'a>(&'a self, plan: &'a ReadPlan) -> Fetching<'a> {
        self.0.fetch(plan)
    }
}

impl ReadSource for ReadOnlyTxnContext {
    fn root(&self) -> &Root {
        &self.0.root
    }

    fn fetch<'a>(&'a self, plan: &'a ReadPlan) -> Fetching<'a> {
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
/// move to another task between polls.
async fn exclusive<T, E: TransactionError>(
    runtime: &Runtime,
    transaction: impl Future<Output = Result<T, E>>,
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
    let mut transaction = pin!(transaction);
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
        exclusive(&self.0.root.runtime, self.run_txn(work)).await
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
        exclusive(&self.0.root.runtime, self.run_txn(work)).await
    }

    /// Runs every attempt of a transaction in the context's access mode at
    /// the scope's options, handing each attempt's context to `work`.
    async fn run_txn<C: Context, T, E: TransactionError>(
        &self,
        work: impl AsyncFn(&C) -> Result<T, E>,
    ) -> Result<T, E> {
        let (root, work) = (&self.0.root, &work);
        root.runtime
            .run_txn(C::ACCESS, &self.0.options, |attempt| async move {
                let context = C::new(Txn {
                    root: Arc::clone(root),
                    attempt,
                });
                let returned = work(&context).await;
                (context.into_txn().attempt, returned)
            })
            .await
    }
}
