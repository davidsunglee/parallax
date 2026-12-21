#![allow(dead_code, reason = "each test binary uses its own share of this port")]

use std::collections::VecDeque;
use std::future::{Future, pending, poll_fn};
use std::num::NonZeroUsize;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::Poll;
use std::time::Duration;

use parallax_core::{
    AcquisitionFuture, ConnectionSource, DatabaseAdapter, DatabaseAuthorization, DatabasePort,
    DeclaredRoutes, Dialect, IsolationLevel, PendingRelease, PortConnection, PortError, PortFuture,
    ReadPolicy, ReleaseOutcome, ResultSet, Route, RouteCapabilities, RouteFailure, Statement,
    TaskId, TransactionEnd, TxnMode, acquire_routed,
};

/// What the call at one position of a script is answered with.
#[derive(Debug)]
pub enum Answer {
    /// The acquisition, begin or finish at this position succeeds.
    Proceed,
    Failure(PortError),
}

/// A call the port received.
#[derive(Debug, Clone, PartialEq)]
pub enum PortCall {
    Acquire(Route),
    AcquireForReservation,
    Begin,
    Rows(Statement),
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
/// An acquisition, a begin and a finish each take the next answer and succeed
/// once none is left. A statement must be answered: one the script does not
/// reach fails the test.
#[derive(Clone)]
pub struct ScriptedPort {
    script: Arc<Mutex<VecDeque<Answer>>>,
    calls: Arc<Mutex<Vec<PortCall>>>,
    reader: Option<RouteCapabilities>,
    waits_forever: bool,
}

impl ScriptedPort {
    pub fn answering(script: impl IntoIterator<Item = Answer>) -> Self {
        Self {
            script: Arc::new(Mutex::new(script.into_iter().collect())),
            calls: Arc::default(),
            reader: None,
            waits_forever: false,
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

    fn record(&self, call: PortCall) {
        self.calls.lock().unwrap().push(call);
    }

    fn next_answer(&self) -> Option<Answer> {
        self.script.lock().unwrap().pop_front()
    }

    fn proceed(&self) -> Result<(), PortError> {
        match self.next_answer() {
            None | Some(Answer::Proceed) => Ok(()),
            Some(Answer::Failure(error)) => Err(error),
        }
    }

    fn connection(&self) -> Box<dyn PortConnection> {
        Box::new(self.clone())
    }

    fn acquired(
        &self,
        route: Route,
        transaction: Option<TxnMode>,
    ) -> Result<Box<dyn PortConnection>, PortError> {
        self.record(PortCall::Acquire(route));
        self.proceed()?;
        if transaction.is_some() {
            self.record(PortCall::Begin);
            self.proceed()?;
        }
        Ok(self.connection())
    }
}

impl DatabaseAdapter for ScriptedPort {
    fn dialect(&self) -> &'static Dialect {
        &Dialect::POSTGRES
    }

    fn open(&self, _: NonZeroUsize) -> PortFuture<'_, Box<dyn DatabasePort>> {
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
        self.record(PortCall::AcquireForReservation);
        let acquired = self.proceed().map(|()| self.connection());
        Box::pin(async move { acquired })
    }

    fn current_task(&self) -> Option<TaskId> {
        None
    }

    fn wait(&self, _: Duration) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        self.record(PortCall::Wait);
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

    fn close(&self) {}
}

impl ConnectionSource for ScriptedPort {
    fn acquire(&self, policy: ReadPolicy, transaction: Option<TxnMode>) -> AcquisitionFuture<'_> {
        Box::pin(acquire_routed(
            policy,
            Duration::MAX,
            move |step| async move {
                self.acquired(step.route, transaction)
                    .map_err(|error| RouteFailure {
                        error,
                        release: None,
                        lost_unused: false,
                    })
            },
        ))
    }
}

impl PortConnection for ScriptedPort {
    fn execute_rows<'a>(&'a self, statement: &'a Statement) -> PortFuture<'a, Box<dyn ResultSet>> {
        self.record(PortCall::Rows(statement.clone()));
        let error = match self.next_answer() {
            Some(Answer::Failure(error)) => error,
            answer => panic!("{answer:?} answers no rows: {statement:?}"),
        };
        Box::pin(async move {
            yielded().await;
            Err(error)
        })
    }

    fn execute_count<'a>(&'a self, statement: &'a Statement) -> PortFuture<'a, u64> {
        panic!("no script answers a count: {statement:?}")
    }

    fn release(self: Box<Self>) -> PendingRelease {
        self.record(PortCall::Release);
        PendingRelease::settled(ReleaseOutcome::Returned)
    }

    fn finish(self: Box<Self>, end: TransactionEnd) -> PortFuture<'static, PendingRelease> {
        self.record(PortCall::Finish(end));
        let finished = self.proceed();
        Box::pin(async move {
            yielded().await;
            let released = self.release();
            finished.map(|()| released)
        })
    }
}

/// A wait in progress, which records being dropped before it completes.
struct Waiting<'a> {
    port: &'a ScriptedPort,
    completed: bool,
}

impl Waiting<'_> {
    fn complete(mut self) {
        self.port.record(PortCall::WaitCompleted);
        self.completed = true;
    }
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        if !self.completed {
            self.port.record(PortCall::WaitDropped);
        }
    }
}

/// Completes at its second poll, so that a caller not awaiting it finishes
/// first.
async fn yielded() {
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
