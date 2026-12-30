#![allow(dead_code, reason = "each test binary uses its own share of this port")]

use std::collections::VecDeque;
use std::future::{Future, pending, poll_fn};
use std::iter;
use std::num::NonZeroUsize;
use std::pin::{Pin, pin};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Wake, Waker};
use std::thread;
use std::time::Duration;

use parallax_core::{
    AttributeDeclaration, CellError, CleanupCode, CleanupOccasion, ConnectionAcquisitionFuture,
    ConnectionReleaseOutcome, ConnectionReleaseSettlement, ConnectionSource, ContextSource,
    DatabaseAdapter, DatabaseAuthorization, DatabaseError, DatabasePort, DeclaredRoutes, Dialect,
    DomainModel, EndedTransaction, EndingFuture, EntityDeclaration, EntityIdentity,
    IndexDeclaration, IsolationLevel, KeySequence, NativeCell, NativeFailure, NeutralType,
    OrderedWriteFuture, OrderedWriteResult, OrderedWriteTransport, PendingConnectionRelease,
    PoolMetricsSource, PortConnection, PortError, PortFuture, PrimaryKeyGeneration, ReadPolicy,
    ResourceReport, ResourceReportSink, ResultSet, ResultSetRow, Route, RouteCapabilities,
    RouteFailure, Statement, TaskId, TemporalBound, TransactionAttempt, TransactionEnd,
    TransactionOpening, Value, acquire_routed, form_model,
};

/// Lends a transaction's closure its attempt and nothing beside it.
pub struct Bare;

impl ContextSource<()> for Bare {
    type Context = TransactionAttempt<()>;

    fn context_for(attempt: TransactionAttempt<()>) -> TransactionAttempt<()> {
        attempt
    }

    fn attempt_of(context: TransactionAttempt<()>) -> TransactionAttempt<()> {
        context
    }
}

/// Polls `future` until it completes, waking itself, as nothing it awaits
/// here waits on anything outside it.
pub fn run<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let mut context = Context::from_waker(Waker::noop());
    for _ in 0..1000 {
        if let Poll::Ready(output) = future.as_mut().poll(&mut context) {
            return output;
        }
    }
    unreachable!("work on a scripted port completes within a thousand polls")
}

/// Polls `future` only once it is woken, until it completes, so work waiting
/// on what never wakes it fails the test.
pub fn run_woken<F: Future>(future: F) -> F::Output {
    struct Woken(AtomicBool);

    impl Wake for Woken {
        fn wake(self: Arc<Self>) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    let woken = Arc::new(Woken(AtomicBool::new(true)));
    let waker = Waker::from(Arc::clone(&woken));
    let mut context = Context::from_waker(&waker);
    let mut future = pin!(future);
    loop {
        assert!(
            woken.0.swap(false, Ordering::SeqCst),
            "the work waits on nothing that wakes it"
        );
        if let Poll::Ready(output) = future.as_mut().poll(&mut context) {
            return output;
        }
    }
}

/// Polls `future` `count` times and drops it unfinished.
pub fn dropped_after<F: Future>(count: usize, future: F) {
    let mut future = pin!(future);
    for _ in 0..count {
        let polled = future
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()));
        assert!(polled.is_pending());
    }
}

/// Both futures run in one task, the first polled before the second.
pub async fn both<A, B>(first: impl Future<Output = A>, second: impl Future<Output = B>) -> (A, B) {
    let (mut first, mut second) = (pin!(first), pin!(second));
    let (mut left, mut right) = (None, None);
    poll_fn(|context| {
        if left.is_none()
            && let Poll::Ready(output) = first.as_mut().poll(context)
        {
            left = Some(output);
        }
        if right.is_none()
            && let Poll::Ready(output) = second.as_mut().poll(context)
        {
            right = Some(output);
        }
        if left.is_some() && right.is_some() {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    })
    .await;
    (left.unwrap(), right.unwrap())
}

/// A database failure with this SQLSTATE.
pub fn database_failure(code: &str) -> PortError {
    database_failure_saying(code, "scripted")
}

/// A database failure with this SQLSTATE and the server's `message`.
pub fn database_failure_saying(code: &str, message: &str) -> PortError {
    PortError::Database(DatabaseError::classify(
        &Dialect::POSTGRES,
        NativeFailure {
            code: Some(code),
            message,
            constraint: None,
            schema: None,
            table: None,
        },
    ))
}

/// A call the database fails with this SQLSTATE.
pub fn sqlstate(code: &str) -> Answer {
    Answer::Failure(database_failure(code))
}

/// A release that found its connection suspect, and so closed it.
pub fn suspect() -> ConnectionReleaseOutcome {
    ConnectionReleaseOutcome::invalidated(CleanupCode::Suspect.into())
}

/// The report of a [`suspect`] release that no handler received.
pub const SUSPECT: ResourceReport = ResourceReport::Cleanup {
    occasion: CleanupOccasion::Operation,
    code: CleanupCode::Suspect,
};

pub const ACCOUNT: EntityIdentity = EntityIdentity::new(None, "Account");
pub const WALLET: EntityIdentity = EntityIdentity::new(None, "Wallet");
pub const TICKET: EntityIdentity = EntityIdentity::new(None, "Ticket");

/// Versioned accounts holding `texts`, of which a `code` is unique,
/// unversioned wallets, and tickets, each of whose keys is reserved alone.
pub fn model(texts: &[&'static str]) -> DomainModel {
    let key = |generation| {
        AttributeDeclaration::new("id", NeutralType::Int64, None).primary_key(Some(generation))
    };
    let assigned = || key(PrimaryKeyGeneration::ApplicationAssigned);
    let reserved = KeySequence::new("ticket_ids", Some(1), None, None);
    let texts_held = texts
        .iter()
        .map(|name| AttributeDeclaration::new(*name, NeutralType::String, None).nullable(true));
    let version =
        AttributeDeclaration::new("version", NeutralType::Int64, None).optimistic_locking(true);
    let unique_code = texts
        .contains(&"code")
        .then(|| IndexDeclaration::new("account_code", ["code"], true));
    form_model(vec![
        EntityDeclaration::new(ACCOUNT)
            .table(Some("account"))
            .attributes(iter::once(assigned()).chain(texts_held).chain([version]))
            .indices(unique_code),
        EntityDeclaration::new(WALLET)
            .table(Some("wallet"))
            .attributes([assigned()]),
        EntityDeclaration::new(TICKET)
            .table(Some("ticket"))
            .attributes([key(PrimaryKeyGeneration::KeySequence(reserved))]),
    ])
    .unwrap()
}

/// A row of values in projection order, each read as a provider reads a
/// cell: a value of another type than the one asked for cannot be read.
struct Cells(Vec<Value>);

impl ResultSetRow for Cells {
    fn width(&self) -> usize {
        self.0.len()
    }

    fn value(&self, column: usize, neutral_type: NeutralType) -> Result<Value, CellError> {
        let value = &self.0[column];
        let readable = matches!(
            (value, neutral_type),
            (Value::Null, _)
                | (Value::Boolean(_), NeutralType::Boolean)
                | (Value::Int64(_), NeutralType::Int64)
                | (Value::Float64(_), NeutralType::Float64)
                | (Value::String(_), NeutralType::String)
        );
        readable
            .then(|| value.clone())
            .ok_or_else(|| CellError::new(column, neutral_type, "not a value of the type"))
    }

    fn temporal_bound(&self, column: usize) -> Result<Option<TemporalBound>, CellError> {
        Err(CellError::new(
            column,
            NeutralType::Timestamp,
            "not a value of the type",
        ))
    }

    fn json(&self, column: usize) -> Result<Option<&str>, CellError> {
        Err(CellError::new(
            column,
            NeutralType::String,
            "not a value of the type",
        ))
    }

    fn native(&self, _: usize) -> Option<NativeCell> {
        None
    }
}

/// The rows one statement answers.
#[derive(Debug)]
pub enum ScriptedRows {
    /// Each row's values in projection order.
    Held(Vec<Vec<Value>>),
    /// More rows than a snapshot indexes, none of which can be read.
    Countless,
}

impl ScriptedRows {
    fn into_result_set(self) -> Box<dyn ResultSet> {
        match self {
            Self::Held(rows) => Box::new(HeldRows(rows.into_iter().map(Cells).collect())),
            Self::Countless => Box::new(CountlessRows),
        }
    }
}

struct HeldRows(Vec<Cells>);

impl ResultSet for HeldRows {
    fn len(&self) -> usize {
        self.0.len()
    }

    fn row(&self, index: usize) -> &dyn ResultSetRow {
        &self.0[index]
    }
}

struct CountlessRows;

impl ResultSet for CountlessRows {
    fn len(&self) -> usize {
        usize::try_from(u64::from(u32::MAX) + 1).unwrap()
    }

    fn row(&self, _: usize) -> &dyn ResultSetRow {
        unreachable!("a countless answer is refused before a row is read")
    }
}

/// What the call at one position of a script is answered with.
#[derive(Debug)]
pub enum Answer {
    /// The acquisition, begin or finish at this position succeeds.
    Proceed,
    Failure(PortError),
    /// The acquisition at this position fails having taken a connection, whose
    /// release came to this.
    Unacquired(PortError, ConnectionReleaseOutcome),
    /// The acquisition, begin, statement or finish at this position never
    /// answers.
    Never,
    /// The rows the lone statement at this position answers.
    Rows(ScriptedRows),
    /// The rows the lone write at this position affects.
    Count(u64),
    /// What the ordered invocation at this position establishes.
    OrderedWrites(OrderedWriteResult),
    /// The rows each statement of the pipeline at this position answers.
    Pipeline(Vec<ScriptedRows>),
    /// The rows the pipeline at this position answers whatever the number of
    /// its statements.
    Miscounted(Vec<ScriptedRows>),
}

/// A call the port received.
#[derive(Debug, Clone, PartialEq)]
pub enum PortCall {
    Acquire(Route),
    AcquireForReservation,
    Begin,
    Rows(Statement),
    Count(Statement),
    OrderedWrites(Vec<Statement>),
    Pipeline(Vec<Statement>),
    Finish(TransactionEnd),
    Release,
    Wait,
    WaitCompleted,
    WaitDropped,
}

/// A port that answers by position and records every call it receives. A
/// clone shares the script and the record, so the adapter, the port it opens,
/// that port's source and every connection acquired from it are one value.
///
/// An acquisition, a begin and a finish each take the next answer, and succeed
/// without one where none is left or the next belongs to a statement. A
/// statement must be answered: one the script does not reach, or whose answer
/// is of another kind, fails the test.
///
/// A release settles at once as returned, unless the port was given what the
/// next one comes to. What none awaits is reported to the sink the port was
/// opened with.
///
/// Its connections hold ordered write transport where the script it began with
/// answers an ordered invocation.
#[derive(Clone)]
pub struct ScriptedPort {
    script: Arc<Mutex<VecDeque<Answer>>>,
    calls: Arc<Mutex<Vec<PortCall>>>,
    recording: Arc<AtomicBool>,
    sink: Arc<Mutex<ResourceReportSink>>,
    releases: Arc<Mutex<VecDeque<Option<ConnectionReleaseOutcome>>>>,
    settlements: Arc<Mutex<VecDeque<ConnectionReleaseSettlement>>>,
    closes_to: ConnectionReleaseOutcome,
    reader: Option<RouteCapabilities>,
    begins_in: Duration,
    waits_forever: bool,
    holds_ordered_writes: bool,
}

impl ScriptedPort {
    pub fn answering(script: impl IntoIterator<Item = Answer>) -> Self {
        let script: VecDeque<Answer> = script.into_iter().collect();
        let holds_ordered_writes = script
            .iter()
            .any(|answer| matches!(answer, Answer::OrderedWrites(_)));
        Self {
            script: Arc::new(Mutex::new(script)),
            calls: Arc::default(),
            recording: Arc::new(AtomicBool::new(true)),
            sink: Arc::new(Mutex::new(ResourceReportSink::inert())),
            releases: Arc::default(),
            settlements: Arc::default(),
            closes_to: ConnectionReleaseOutcome::returned(),
            reader: None,
            begins_in: Duration::ZERO,
            waits_forever: false,
            holds_ordered_writes,
        }
    }

    /// The port with a reader that begins a read-only transaction at `levels`.
    pub fn with_reader_at(self, levels: &'static [IsolationLevel]) -> Self {
        Self {
            reader: Some(RouteCapabilities {
                read_only_isolation: levels,
            }),
            ..self
        }
    }

    /// The port with its next releases coming to `releases` in turn, each
    /// settled at once, or left running where there is none.
    pub fn releasing(
        self,
        releases: impl IntoIterator<Item = Option<ConnectionReleaseOutcome>>,
    ) -> Self {
        self.releases.lock().unwrap().extend(releases);
        self
    }

    /// The port whose closing releases a connection it held to `closes_to`.
    pub fn closing_to(self, closes_to: ConnectionReleaseOutcome) -> Self {
        Self { closes_to, ..self }
    }

    /// The port with ordered write transport, whatever its script answers.
    pub fn with_ordered_writes(self) -> Self {
        Self {
            holds_ordered_writes: true,
            ..self
        }
    }

    pub fn has_running_release(&self) -> bool {
        !self.settlements.lock().unwrap().is_empty()
    }

    /// Settles the first release left running with `outcome`.
    pub fn settle(&self, outcome: ConnectionReleaseOutcome) {
        let settlement = self.settlements.lock().unwrap().pop_front();
        settlement.unwrap().settle(outcome);
    }

    /// The port whose transactions each take `begins_in` to begin.
    pub fn beginning_in(self, begins_in: Duration) -> Self {
        Self { begins_in, ..self }
    }

    /// The port with waits that never complete.
    pub fn waiting_forever(self) -> Self {
        Self {
            waits_forever: true,
            ..self
        }
    }

    pub fn calls(&self) -> Vec<PortCall> {
        self.calls.lock().unwrap().clone()
    }

    /// Records no later call, so that answering one allocates only what the
    /// port's contract has it hand over.
    pub fn stop_recording(&self) {
        self.recording.store(false, Ordering::SeqCst);
    }

    fn record(&self, call: impl FnOnce() -> PortCall) {
        if self.recording.load(Ordering::SeqCst) {
            self.calls.lock().unwrap().push(call());
        }
    }

    fn next_answer(&self) -> Option<Answer> {
        self.script.lock().unwrap().pop_front()
    }

    fn proceed(&self) -> Result<(), PortError> {
        let answer = self
            .script
            .lock()
            .unwrap()
            .pop_front_if(|next| matches!(next, Answer::Proceed | Answer::Failure(_)));
        match answer {
            Some(Answer::Failure(error)) => Err(error),
            _ => Ok(()),
        }
    }

    /// Whether the call at this position never answers.
    fn stalls(&self) -> bool {
        let mut script = self.script.lock().unwrap();
        script
            .pop_front_if(|next| matches!(next, Answer::Never))
            .is_some()
    }

    /// The failure, and its release, of an acquisition that took a connection.
    fn unacquired(&self) -> Option<RouteFailure> {
        let mut script = self.script.lock().unwrap();
        match script.pop_front_if(|next| matches!(next, Answer::Unacquired(..))) {
            Some(Answer::Unacquired(error, release)) => Some(RouteFailure {
                error,
                release: Some(release),
                lost_unused: false,
            }),
            _ => None,
        }
    }

    fn connection(&self) -> Box<dyn PortConnection> {
        Box::new(self.clone())
    }

    async fn acquired(
        &self,
        route: Route,
        transaction: Option<TransactionOpening<'_>>,
    ) -> Result<Box<dyn PortConnection>, PortError> {
        self.record(|| PortCall::Acquire(route));
        self.proceed()?;
        if let Some(opening) = transaction {
            (opening.checked_out)();
            self.record(|| PortCall::Begin);
            thread::sleep(self.begins_in);
            if self.stalls() {
                pending::<()>().await;
            }
            self.proceed()?;
        }
        Ok(self.connection())
    }
}

impl DatabaseAdapter for ScriptedPort {
    fn dialect(&self) -> &'static Dialect {
        &Dialect::POSTGRES
    }

    fn open(
        &self,
        _: NonZeroUsize,
        sink: ResourceReportSink,
    ) -> PortFuture<'_, Box<dyn DatabasePort>> {
        *self.sink.lock().unwrap() = sink;
        let port: Box<dyn DatabasePort> = Box::new(self.clone());
        Box::pin(async move { Ok(port) })
    }
}

impl DatabasePort for ScriptedPort {
    fn dialect(&self) -> &'static Dialect {
        &Dialect::POSTGRES
    }

    fn declared_routes(&self) -> DeclaredRoutes {
        DeclaredRoutes {
            reader: self.reader,
        }
    }

    fn pool_metrics_sources(&self) -> Vec<Arc<dyn PoolMetricsSource>> {
        Vec::new()
    }

    fn login_identity(&self) -> Arc<str> {
        "scripted".into()
    }

    fn login_source(&self) -> Arc<dyn ConnectionSource> {
        Arc::new(self.clone())
    }

    fn principal_source(
        &self,
        _: DatabaseAuthorization,
    ) -> Result<Arc<dyn ConnectionSource>, PortError> {
        unreachable!("a scripted port serves its login alone")
    }

    fn acquire_for_reservation(&self) -> PortFuture<'_, Box<dyn PortConnection>> {
        self.record(|| PortCall::AcquireForReservation);
        let acquired = self.proceed().map(|()| self.connection());
        Box::pin(async move { acquired })
    }

    fn current_task(&self) -> Option<TaskId> {
        None
    }

    fn wait(&self, _: Duration) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        self.record(|| PortCall::Wait);
        let waiting = Waiting {
            port: self,
            completed: false,
        };
        Box::pin(async move {
            if waiting.port.waits_forever {
                pending::<()>().await;
            }
            waiting.complete();
        })
    }

    fn close(&self) {
        let sink = self.sink.lock().unwrap().clone();
        sink.report_cleanup(CleanupOccasion::Shutdown, &self.closes_to);
    }
}

impl ConnectionSource for ScriptedPort {
    fn acquire<'a>(
        &'a self,
        policy: ReadPolicy,
        transaction: Option<TransactionOpening<'a>>,
    ) -> ConnectionAcquisitionFuture<'a> {
        Box::pin(async move {
            let nowhere = ResourceReportSink::inert();
            acquire_routed(policy, Duration::MAX, &nowhere, |step| async move {
                if let Some(failure) = self.unacquired() {
                    self.record(|| PortCall::Acquire(step.route));
                    return Err(failure);
                }
                if self.stalls() {
                    self.record(|| PortCall::Acquire(step.route));
                    pending::<()>().await;
                }
                self.acquired(step.route, transaction)
                    .await
                    .map_err(|error| RouteFailure {
                        error,
                        release: None,
                        lost_unused: false,
                    })
            })
            .await
        })
    }
}

impl PortConnection for ScriptedPort {
    fn execute_rows<'a>(&'a self, statement: &'a Statement) -> PortFuture<'a, Box<dyn ResultSet>> {
        self.record(|| PortCall::Rows(statement.clone()));
        let answered = match self.next_answer() {
            Some(Answer::Rows(rows)) => Ok(rows.into_result_set()),
            Some(Answer::Never) => return Box::pin(pending()),
            Some(Answer::Failure(error)) => Err(error),
            answer => panic!("{answer:?} does not answer the rows of {statement:?}"),
        };
        Box::pin(async move { answered })
    }

    fn execute_rows_pipeline<'a>(
        &'a self,
        statements: &'a [Statement],
    ) -> PortFuture<'a, Vec<Box<dyn ResultSet>>> {
        self.record(|| PortCall::Pipeline(statements.to_vec()));
        let answered = match self.next_answer() {
            Some(Answer::Pipeline(answers)) if answers.len() == statements.len() => Ok(answers),
            Some(Answer::Miscounted(answers)) => Ok(answers),
            Some(Answer::Never) => return Box::pin(pending()),
            Some(Answer::Failure(error)) => Err(error),
            answer => panic!("{answer:?} does not answer the pipeline {statements:?}"),
        };
        let answered = answered.map(|answers| {
            let answers = answers.into_iter().map(ScriptedRows::into_result_set);
            answers.collect()
        });
        Box::pin(async move {
            yielded().await;
            answered
        })
    }

    fn execute_count<'a>(&'a self, statement: &'a Statement) -> PortFuture<'a, u64> {
        self.record(|| PortCall::Count(statement.clone()));
        let answered = match self.next_answer() {
            Some(Answer::Count(count)) => Ok(count),
            Some(Answer::Never) => return Box::pin(pending()),
            Some(Answer::Failure(error)) => Err(error),
            answer => panic!("{answer:?} does not answer the count of {statement:?}"),
        };
        Box::pin(async move {
            yielded().await;
            answered
        })
    }

    fn ordered_write_transport(&self) -> Option<&dyn OrderedWriteTransport> {
        self.holds_ordered_writes
            .then_some(self as &dyn OrderedWriteTransport)
    }

    fn release(self: Box<Self>) -> PendingConnectionRelease {
        self.record(|| PortCall::Release);
        let sink = self.sink.lock().unwrap().clone();
        let release = self.releases.lock().unwrap().pop_front();
        if let Some(outcome) = release.unwrap_or_else(|| Some(ConnectionReleaseOutcome::returned()))
        {
            return PendingConnectionRelease::settled(outcome, &sink);
        }
        let (settlement, release) = PendingConnectionRelease::running(&sink);
        self.settlements.lock().unwrap().push_back(settlement);
        release
    }

    fn finish(self: Box<Self>, end: TransactionEnd) -> EndingFuture {
        self.record(|| PortCall::Finish(end));
        if self.stalls() {
            return Box::pin(pending());
        }
        let result = self.proceed();
        Box::pin(async move {
            yielded().await;
            EndedTransaction {
                result,
                release: self.release(),
            }
        })
    }
}

impl OrderedWriteTransport for ScriptedPort {
    fn execute_ordered_writes<'a>(&'a self, statements: &'a [Statement]) -> OrderedWriteFuture<'a> {
        self.record(|| PortCall::OrderedWrites(statements.to_vec()));
        let answered = match self.next_answer() {
            Some(Answer::OrderedWrites(result)) => result,
            Some(Answer::Never) => return Box::pin(pending()),
            answer => panic!("{answer:?} does not answer the ordered writes {statements:?}"),
        };
        Box::pin(async move { answered })
    }
}

/// A wait in progress, which records being dropped before it completes.
struct Waiting<'a> {
    port: &'a ScriptedPort,
    completed: bool,
}

impl Waiting<'_> {
    fn complete(mut self) {
        self.port.record(|| PortCall::WaitCompleted);
        self.completed = true;
    }
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        if !self.completed {
            self.port.record(|| PortCall::WaitDropped);
        }
    }
}

/// Completes at its second poll, so that a caller not awaiting it finishes
/// first.
pub async fn yielded() {
    let mut polled = false;
    poll_fn(|context| {
        if polled {
            Poll::Ready(())
        } else {
            polled = true;
            context.waker().wake_by_ref();
            Poll::Pending
        }
    })
    .await;
}
