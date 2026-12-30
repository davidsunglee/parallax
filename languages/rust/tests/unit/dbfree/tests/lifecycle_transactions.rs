//! What a transaction tells its handlers: its attempts, what each reads and
//! flushes on its connection, and how each ends, failed and dropped ones
//! included.

mod observed_reads;
mod scripted_port;

use std::cell::Cell;
use std::future::{Future, pending, poll_fn};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::pin::pin;
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

use observed_reads::{TICKET, amend, answering, drained, held, orders, runtime, serving, transact};
use parallax_core::{
    AccessMode, BoxError, CleanupCode, Concurrency, ConnectionAcquisitionError,
    ConnectionAcquisitionReason, ConnectionReleaseDisposition, DatabaseRuntime, Error,
    ExecutionEvent, IsolationLevel, KeySequence, LifecycleHandler, LifecycleProvider,
    OrderedWriteResult, PortError, ReadPlan, ReadPurpose, ResourceReport, RetryPolicy,
    RootExecution, StatementOutcome, StreamRead, TransactionAttempt, TransactionEnd,
    TransactionError, TransactionOptions, Value,
};
use parallax_lifecycle_recorder::{EventField, LifecycleRecorder, RecordedEvent};
use scripted_port::{
    Answer, PortCall, SUSPECT, ScriptedPort, ScriptedRows, both, database_failure, dropped_after,
    run, run_woken, sqlstate, suspect, yielded,
};

/// A root over a scripted port, and what one provider of it recorded.
struct Observed {
    port: ScriptedPort,
    recorder: LifecycleRecorder,
    runtime: Arc<DatabaseRuntime<()>>,
}

/// The work of one attempt of a transaction over `observed`.
#[derive(Clone, Copy)]
struct Transaction<'a> {
    observed: &'a Observed,
    attempt: &'a TransactionAttempt<()>,
}

impl Observed {
    fn over(port: ScriptedPort) -> Self {
        Self::serving("scripted", port)
    }

    /// A root serving a selection of this `edition`.
    fn serving(edition: &'static str, port: ScriptedPort) -> Self {
        let recorder = LifecycleRecorder::default();
        let runtime = serving(edition, &port, vec![Box::new(recorder.clone())]);
        Self {
            port,
            recorder,
            runtime,
        }
    }

    fn answering(script: impl IntoIterator<Item = Answer>) -> Self {
        Self::over(ScriptedPort::answering(script))
    }

    async fn transact<E: TransactionError>(
        &self,
        access: AccessMode,
        options: &TransactionOptions,
        body: impl AsyncFn(Transaction<'_>) -> Result<(), E>,
    ) -> Result<(), E> {
        let body = &body;
        transact(&self.runtime, access, options, async |attempt| {
            let observed = self;
            body(Transaction { observed, attempt }).await
        })
        .await
    }

    /// Runs `body` in a writable transaction of at most `retries` retries.
    async fn writing<E: TransactionError>(
        &self,
        retries: u32,
        body: impl AsyncFn(Transaction<'_>) -> Result<(), E>,
    ) -> Result<(), E> {
        self.transact(AccessMode::ReadWrite, &optimistic(retries), body)
            .await
    }

    /// Everything the recorder received of each root execution, in the order
    /// they opened.
    fn transcripts(&self) -> Vec<Vec<String>> {
        let events = self.recorder.events();
        let told_of = |root: &RootExecution| {
            let told = events.iter().filter(|e| e.execution_id == root.id());
            told.map(ToString::to_string).collect()
        };
        self.recorder.roots().iter().map(told_of).collect()
    }

    /// Everything the recorder received, less the `skipped` events that open
    /// it.
    fn transcript_after(&self, skipped: &[&str]) -> Vec<String> {
        let mut transcript = self.recorder.transcript();
        let rest = transcript.split_off(skipped.len());
        assert_eq!(transcript, skipped);
        rest
    }
}

fn optimistic(retries: u32) -> TransactionOptions {
    TransactionOptions::default()
        .with_retry_policy(RetryPolicy::new(retries))
        .with_concurrency_preference(Concurrency::Optimistic)
}

impl<'a> Transaction<'a> {
    /// The stream of every order in pages of one, and its first page's plan.
    fn stream(self) -> Result<(StreamRead<'a, ()>, ReadPlan), Error> {
        let runtime = &self.observed.runtime;
        self.attempt
            .stream(orders(runtime, &[]), 1, ReadPurpose::Typed)
    }

    /// Reads every order.
    async fn read(self) -> Result<(), Error> {
        let runtime = &self.observed.runtime;
        self.attempt
            .read(&orders(runtime, &[]), ReadPurpose::Typed, |_, _| Ok(()))
            .await
    }

    /// Assigns `field` of account `id`, stated at version 1.
    async fn amend(self, id: i64, field: &'static str) -> Result<(), Error> {
        amend(self.attempt, id, field).await
    }

    /// The next key of a ticket.
    async fn next_ticket(self) -> Result<Value, Error> {
        let model = self.attempt.adopted_selection().model();
        let tickets = model.entity(&TICKET).unwrap();
        self.attempt.next_key(tickets).await
    }
}

fn event<'e>(events: &'e [RecordedEvent], transition: &str) -> &'e RecordedEvent {
    events
        .iter()
        .find(|event| event.transition == transition)
        .unwrap()
}

/// The last event of `transition` that `observed` recorded.
fn last(observed: &Observed, transition: &str) -> RecordedEvent {
    let mut events = observed.recorder.events().into_iter().rev();
    events.find(|event| event.transition == transition).unwrap()
}

/// The texts of `fields`, where `event` carries them.
fn texts<const N: usize>(event: &RecordedEvent, fields: [EventField; N]) -> [Option<&str>; N] {
    fields.map(|field| event.text(field))
}

fn one_order() -> Answer {
    answering([&[&[1]]])
}

const NOT_AWAITED: (ConnectionReleaseDisposition, &[CleanupCode]) = (
    ConnectionReleaseDisposition::Unconfirmed,
    &[CleanupCode::NotAwaited],
);

/// How every transaction that begins opens its transcript.
const BEGUN: [&str; 4] = [
    "transactionInvocationStarted 1",
    "transactionAttemptStarted 2<1",
    "acquisitionStarted 3<2",
    "acquisitionFinished 3<2 acquired",
];

#[test]
fn a_read_only_transaction_reports_no_concurrency_preference() {
    let observed = Observed::answering([]);
    let options = optimistic(0).with_isolation(IsolationLevel::Serializable);
    run(observed.transact(AccessMode::ReadOnly, &options, async |_| Ok::<_, Error>(()))).unwrap();
    let events = observed.recorder.events();
    assert_eq!(
        texts(
            &events[0],
            [
                EventField::AccessMode,
                EventField::Isolation,
                EventField::Concurrency
            ]
        ),
        [Some("read-only"), Some("serializable"), None]
    );
}

/// What a transaction in `access` mode on each of `observed` comes to, run
/// together. Each reads every order, the first in its second attempt, and
/// neither returns before both have read.
fn together(access: AccessMode, observed: [&Observed; 2]) -> [Result<(), Error>; 2] {
    let (conflicts, reads) = (Cell::new(true), Cell::new(0));
    let options = optimistic(1);
    let reading = async |tx: Transaction<'_>| {
        assert_eq!(tx.attempt.edition(), tx.observed.runtime.adopt().edition());
        let read = tx.read().await;
        reads.set(reads.get() + 1);
        while reads.get() < 2 {
            yielded().await;
        }
        read
    };
    let first = observed[0].transact(access, &options, async |tx| {
        if conflicts.replace(false) {
            return Ok(());
        }
        reading(tx).await
    });
    let second = observed[1].transact(access, &options, reading);
    let (first, second) = run(both(first, second));
    [first, second]
}

/// A port whose first commit fails with a conflict, and which answers `then`
/// after that.
fn conflicting(then: impl IntoIterator<Item = Answer>) -> ScriptedPort {
    let conflict = [Answer::Proceed, Answer::Proceed, sqlstate("40001")];
    ScriptedPort::answering(conflict.into_iter().chain(then))
}

/// What a root execution tells whose first attempt fails to commit and whose
/// second commits after one read.
const COMMITTED_AT_ITS_SECOND_ATTEMPT: [&str; 18] = [
    "transactionInvocationStarted 1",
    "transactionAttemptStarted 2<1",
    "acquisitionStarted 3<2",
    "acquisitionFinished 3<2 acquired",
    "releaseStarted 4<2",
    "releaseFinished 4<2",
    "transactionAttemptFinished 2<1 rolledBack",
    "transactionAttemptStarted 5<1",
    "acquisitionStarted 6<5",
    "acquisitionFinished 6<5 acquired",
    "readStarted 7<5",
    "databaseCallStarted 8<7",
    "databaseCallFinished 8<7 readCompleted",
    "readFinished 7<5 completed",
    "releaseStarted 9<5",
    "releaseFinished 9<5",
    "transactionAttemptFinished 5<1 committed",
    "transactionInvocationFinished 1 committed",
];

/// What a root execution tells that commits after one read.
const COMMITTED_AFTER_ITS_READ: [&str; 12] = [
    "transactionInvocationStarted 1",
    "transactionAttemptStarted 2<1",
    "acquisitionStarted 3<2",
    "acquisitionFinished 3<2 acquired",
    "readStarted 4<2",
    "databaseCallStarted 5<4",
    "databaseCallFinished 5<4 readCompleted",
    "readFinished 4<2 completed",
    "releaseStarted 6<2",
    "releaseFinished 6<2",
    "transactionAttemptFinished 2<1 committed",
    "transactionInvocationFinished 1 committed",
];

#[test]
fn transactions_that_run_together_each_tell_of_their_own_attempts() {
    for access in [AccessMode::ReadWrite, AccessMode::ReadOnly] {
        let first = Observed::serving("first", conflicting([one_order()]));
        let second = Observed::serving("second", ScriptedPort::answering([one_order()]));
        for ended in together(access, [&first, &second]) {
            ended.unwrap();
        }
        assert_eq!(first.transcripts(), [COMMITTED_AT_ITS_SECOND_ATTEMPT]);
        assert_eq!(second.transcripts(), [COMMITTED_AFTER_ITS_READ]);
        for (observed, edition) in [(&first, "first"), (&second, "second")] {
            let started = last(observed, "transactionAttemptStarted");
            assert_eq!(started.text(EventField::Edition), Some(edition));
        }

        let shared = Observed::over(conflicting([one_order(), one_order()]));
        for ended in together(access, [&shared, &shared]) {
            ended.unwrap();
        }
        assert_eq!(
            shared.transcripts(),
            [
                COMMITTED_AT_ITS_SECOND_ATTEMPT.to_vec(),
                COMMITTED_AFTER_ITS_READ.to_vec()
            ]
        );
    }
}

#[test]
fn transactions_that_fail_together_each_fail_as_their_own_events_say() {
    let first = conflicting([Answer::Proceed, Answer::Proceed, sqlstate("22012")]);
    let second = ScriptedPort::answering([Answer::Proceed, Answer::Proceed, sqlstate("22003")]);
    let observed = [
        Observed::serving("first", first),
        Observed::serving("second", second),
    ];
    let failures = together(AccessMode::ReadWrite, observed.each_ref()).map(Result::unwrap_err);
    let expected = [
        (
            ["first", "22012"],
            "transactionAttemptFinished 5<1 rolledBack caused by 7",
            "transactionInvocationFinished 1 failed caused by 5",
        ),
        (
            ["second", "22003"],
            "transactionAttemptFinished 2<1 rolledBack caused by 4",
            "transactionInvocationFinished 1 failed caused by 2",
        ),
    ];
    for ((observed, failure), ([edition, code], attempt, invocation)) in
        observed.iter().zip(&failures).zip(expected)
    {
        assert_eq!(failure.edition().unwrap(), edition);
        let failure = failure.to_string();
        assert!(failure.contains(code), "{failure}");
        for finished in [attempt, invocation] {
            let told = last(observed, finished.split(' ').next().unwrap());
            assert_eq!(told.to_string(), finished);
            assert_eq!(told.text(EventField::Message), Some(&*failure));
        }
    }
}

#[test]
fn each_flush_precedes_what_waits_on_it_and_holds_the_calls_it_makes() {
    let observed = Observed::answering([
        Answer::Proceed,
        Answer::Proceed,
        Answer::Count(1),
        one_order(),
        Answer::OrderedWrites(OrderedWriteResult::Complete(vec![
            StatementOutcome::Affected(1),
            StatementOutcome::Affected(1),
        ])),
    ]);
    run(observed.writing(0, async |tx| {
        tx.amend(1, "owner").await?;
        tx.read().await?;
        tx.amend(2, "owner").await?;
        tx.amend(3, "note").await
    }))
    .unwrap();
    assert_eq!(
        observed.transcript_after(&BEGUN),
        [
            "flushStarted 4<2",
            "databaseCallStarted 5<4",
            "databaseCallFinished 5<4 writeCompleted",
            "flushFinished 4<2 completed",
            "readStarted 6<2",
            "databaseCallStarted 7<6",
            "databaseCallFinished 7<6 readCompleted",
            "readFinished 6<2 completed",
            "flushStarted 8<2",
            "databaseCallStarted 9<8",
            "databaseCallStarted 10<8",
            "databaseCallFinished 9<8 writeCompleted",
            "databaseCallFinished 10<8 writeCompleted",
            "flushFinished 8<2 completed",
            "releaseStarted 11<2",
            "releaseFinished 11<2",
            "transactionAttemptFinished 2<1 committed",
            "transactionInvocationFinished 1 committed",
        ]
    );
    let events = observed.recorder.events();
    let triggers: Vec<_> = events
        .iter()
        .filter_map(|e| e.text(EventField::Trigger))
        .collect();
    assert_eq!(triggers, ["read-dependency", "pre-commit"]);
    let alone = &events[6];
    assert_eq!(
        [EventField::AffectedRows, EventField::SharedTimingId].map(|field| alone.count(field)),
        [Some(1), None]
    );
    let [first, second] = [&events[15], &events[16]];
    for call in [first, second] {
        assert_eq!(
            [EventField::AffectedRows, EventField::SharedTimingId].map(|field| call.count(field)),
            [Some(1), Some(9)]
        );
    }
    assert_eq!(
        first.duration(EventField::Duration).unwrap(),
        second.duration(EventField::Duration).unwrap()
    );
    assert_eq!(
        texts(&events[13], [EventField::Target, EventField::Kind]),
        [Some("sales.Account"), Some("write")]
    );
}

#[test]
fn each_attempt_reports_the_verdict_on_its_failure_whatever_retries_are_left() {
    let observed = Observed::answering([
        Answer::Proceed,
        Answer::Proceed,
        sqlstate("40001"),
        Answer::Proceed,
        Answer::Proceed,
        sqlstate("40001"),
    ]);
    let failure = run(observed.writing(1, async |_| Ok::<_, Error>(()))).unwrap_err();
    assert_eq!(
        observed.transcript_after(&BEGUN),
        [
            "releaseStarted 4<2",
            "releaseFinished 4<2",
            "transactionAttemptFinished 2<1 rolledBack",
            "transactionAttemptStarted 5<1",
            "acquisitionStarted 6<5",
            "acquisitionFinished 6<5 acquired",
            "releaseStarted 7<5",
            "releaseFinished 7<5",
            "transactionAttemptFinished 5<1 rolledBack",
            "transactionInvocationFinished 1 failed caused by 5",
        ]
    );
    let events = observed.recorder.events();
    for attempt in [&events[6], &events[12]] {
        assert_eq!(
            texts(attempt, [EventField::Phase, EventField::Code]),
            [Some("commit"), Some(failure.code())]
        );
        assert_eq!(attempt.flag(EventField::RetryEligible), Some(true));
    }
    assert_eq!(events[7].text(EventField::Edition), Some("scripted"));
}

#[test]
fn a_failed_read_ends_its_attempt_in_the_callback_whatever_the_closure_returns() {
    for (code, eligible) in [("40P01", true), ("22012", false)] {
        for returns_it in [true, false] {
            let observed = Observed::answering([Answer::Proceed, Answer::Proceed, sqlstate(code)]);
            run(observed.writing(0, async |tx| {
                let failed = tx.read().await;
                if returns_it { failed } else { Ok(()) }
            }))
            .unwrap_err();
            assert_eq!(
                observed.transcript_after(&BEGUN),
                [
                    "readStarted 4<2",
                    "databaseCallStarted 5<4",
                    "databaseCallFinished 5<4 failed",
                    "readFinished 4<2 failed caused by 5",
                    "releaseStarted 6<2",
                    "releaseFinished 6<2",
                    "transactionAttemptFinished 2<1 rolledBack caused by 4",
                    "transactionInvocationFinished 1 failed caused by 2",
                ]
            );
            let attempt = last(&observed, "transactionAttemptFinished");
            assert_eq!(
                (
                    attempt.text(EventField::Phase),
                    attempt.flag(EventField::RetryEligible)
                ),
                (Some("callback"), Some(eligible))
            );
        }
    }
}

/// What a caller's closure fails with: a failure of Parallax's, wrapped, or
/// one of its own.
#[derive(Debug)]
enum AppError {
    Parallax(Error),
    Refused,
}

impl From<Error> for AppError {
    fn from(failure: Error) -> Self {
        Self::Parallax(failure)
    }
}

impl TransactionError for AppError {
    fn parallax_error(&self) -> Option<&Error> {
        match self {
            Self::Parallax(failure) => Some(failure),
            Self::Refused => None,
        }
    }
}

#[test]
fn an_attempt_blames_a_failure_its_caller_propagates_and_not_one_its_caller_replaces() {
    let failing = || Observed::answering([Answer::Proceed, Answer::Proceed, sqlstate("40P01")]);
    let wrapping = failing();
    run(wrapping.writing(0, async |tx| Ok::<_, AppError>(tx.read().await?))).unwrap_err();
    let wrapped = last(&wrapping, "transactionAttemptFinished");
    assert_eq!(
        wrapped.to_string(),
        "transactionAttemptFinished 2<1 rolledBack caused by 4"
    );
    assert_eq!(wrapped.flag(EventField::RetryEligible), Some(true));

    let refusing = failing();
    run(refusing.writing(0, async |tx| {
        tx.read().await.unwrap_err();
        Err(AppError::Refused)
    }))
    .unwrap_err();
    let refused = last(&refusing, "transactionAttemptFinished");
    assert_eq!(
        refused.to_string(),
        "transactionAttemptFinished 2<1 rolledBack"
    );
    assert_eq!(
        (
            refused.text(EventField::Code),
            refused.flag(EventField::RetryEligible)
        ),
        (None, Some(false))
    );
    assert_eq!(
        last(&refusing, "transactionInvocationFinished").to_string(),
        "transactionInvocationFinished 1 failed caused by 2"
    );
}

#[test]
fn an_attempt_that_cannot_begin_is_caused_by_its_acquisition_and_has_no_verdict() {
    let unavailable =
        ConnectionAcquisitionError::new(ConnectionAcquisitionReason::Unavailable, None);
    let cases = [
        (
            vec![Answer::Unacquired(
                PortError::Acquisition(unavailable),
                suspect(),
            )],
            "unavailable",
        ),
        (
            vec![Answer::Proceed, sqlstate("08006")],
            "preparation-failed",
        ),
    ];
    for (script, reason) in cases {
        let observed = Observed::answering(script);
        run(observed.writing(2, async |_| Ok::<_, Error>(()))).unwrap_err();
        assert_eq!(
            observed.transcript_after(&BEGUN[..3]),
            [
                "acquisitionFinished 3<2 failed",
                "transactionAttemptFinished 2<1 beginFailed caused by 3",
                "transactionInvocationFinished 1 failed caused by 2",
            ]
        );
        assert_eq!(
            last(&observed, "acquisitionFinished").text(EventField::Reason),
            Some(reason)
        );
        let attempt = last(&observed, "transactionAttemptFinished");
        assert_eq!(
            (
                attempt.text(EventField::Phase),
                attempt.flag(EventField::RetryEligible)
            ),
            (None, None)
        );
    }
}

#[test]
fn a_failed_rollback_is_told_beside_what_the_attempt_rolled_back_for() {
    let observed = Observed::answering([
        Answer::Proceed,
        Answer::Proceed,
        sqlstate("40P01"),
        sqlstate("08006"),
    ]);
    let failure = run(observed.writing(3, async |tx| tx.read().await)).unwrap_err();
    let native_code = |error: &Error| {
        let database = error.as_database_error().unwrap();
        database.native_code().map(str::to_owned)
    };
    assert_eq!(native_code(&failure).as_deref(), Some("40P01"));
    let attempt = last(&observed, "transactionAttemptFinished");
    assert_eq!(
        attempt.to_string(),
        "transactionAttemptFinished 2<1 rollbackFailed caused by 4"
    );
    assert_eq!(
        texts(&attempt, [EventField::Phase, EventField::RollbackCode]),
        [Some("callback"), Some("database-statement-failed")]
    );
    assert_eq!(attempt.flag(EventField::RetryEligible), Some(true));
    let finished = last(&observed, "transactionInvocationFinished");
    assert_eq!(
        finished.text(EventField::Message),
        attempt.text(EventField::Message)
    );
}

#[test]
fn a_transaction_dropped_in_an_operation_finishes_it_first_and_blames_it() {
    let observed = Observed::answering([Answer::Proceed, Answer::Proceed, Answer::Never]);
    dropped_after(1, observed.writing(3, async |tx| tx.read().await));
    assert_eq!(
        observed.transcript_after(&BEGUN),
        [
            "readStarted 4<2",
            "databaseCallStarted 5<4",
            "databaseCallFinished 5<4 failed",
            "readFinished 4<2 failed caused by 5",
            "releaseStarted 6<2",
            "releaseFinished 6<2",
            "transactionAttemptFinished 2<1 rolledBack caused by 4",
            "transactionInvocationFinished 1 failed caused by 2",
        ]
    );
    let attempt = last(&observed, "transactionAttemptFinished");
    assert_eq!(
        texts(&attempt, [EventField::Phase, EventField::Code]),
        [Some("callback"), Some("attempt-rollback-only")]
    );
    assert_eq!(attempt.flag(EventField::RetryEligible), Some(false));
    assert_eq!(
        last(&observed, "releaseFinished").cleanup(),
        Some(NOT_AWAITED)
    );
    let calls = observed.port.calls();
    assert!(
        matches!(
            calls[..],
            [
                PortCall::Acquire(_),
                PortCall::Begin,
                PortCall::Pipeline(_),
                PortCall::Finish(TransactionEnd::Rollback),
            ]
        ),
        "{calls:?}"
    );
}

#[test]
fn a_transaction_dropped_between_operations_is_abandoned_in_its_callback() {
    let observed = Observed::answering([]);
    dropped_after(
        1,
        observed.writing(3, async |_| {
            pending::<()>().await;
            Ok::<_, Error>(())
        }),
    );
    let attempt = last(&observed, "transactionAttemptFinished");
    assert_eq!(
        attempt.to_string(),
        "transactionAttemptFinished 2<1 rolledBack"
    );
    assert_eq!(attempt.text(EventField::Phase), Some("callback"));
}

#[test]
fn an_operation_a_closure_drops_ends_its_attempt_with_the_failure_the_caller_sees() {
    let observed = Observed::answering([Answer::Proceed, Answer::Proceed, Answer::Never]);
    let failure = run(observed.writing(3, async |tx| {
        dropped_after(1, tx.read());
        Ok::<_, Error>(())
    }))
    .unwrap_err();
    assert_eq!(failure.code(), "attempt-rollback-only");
    let attempt = last(&observed, "transactionAttemptFinished");
    assert_eq!(
        attempt.to_string(),
        "transactionAttemptFinished 2<1 rolledBack caused by 4"
    );
    assert_eq!(
        attempt.text(EventField::Message),
        Some(&*failure.to_string())
    );
}

#[test]
fn an_operation_dropped_after_a_conflict_leaves_the_conflict_to_decide_the_replay() {
    let observed = Observed::answering([
        Answer::Proceed,
        Answer::Proceed,
        Answer::Never,
        sqlstate("40001"),
    ]);
    let conflicts = Cell::new(true);
    run(observed.writing(1, async |tx| {
        if conflicts.replace(false) {
            let mut open = pin!(tx.read());
            assert!(poll_fn(|cx| Poll::Ready(open.as_mut().poll(cx).is_pending())).await);
            tx.read().await.unwrap_err();
        }
        Ok::<_, Error>(())
    }))
    .unwrap();
    let mut ends = observed.port.calls();
    ends.retain(|call| matches!(call, PortCall::Finish(_)));
    assert_eq!(
        ends,
        [TransactionEnd::Rollback, TransactionEnd::Commit].map(PortCall::Finish)
    );
}

#[test]
fn a_transaction_dropped_as_it_begins_fails_its_acquisition() {
    let observed = Observed::answering([Answer::Proceed, Answer::Never]);
    dropped_after(1, observed.writing(3, async |_| Ok::<_, Error>(())));
    assert_eq!(
        observed.transcript_after(&BEGUN[..3]),
        [
            "acquisitionFinished 3<2 failed",
            "transactionAttemptFinished 2<1 beginFailed caused by 3",
            "transactionInvocationFinished 1 failed caused by 2",
        ]
    );
}

#[test]
fn a_transaction_dropped_in_its_last_flush_leaves_its_ordered_calls_unconfirmed() {
    let port = ScriptedPort::answering([Answer::Proceed, Answer::Proceed, Answer::Never]);
    let observed = Observed::over(port.with_ordered_writes());
    dropped_after(
        1,
        observed.writing(3, async |tx| {
            tx.amend(1, "owner").await?;
            tx.amend(2, "note").await
        }),
    );
    assert_eq!(
        observed.transcript_after(&BEGUN),
        [
            "flushStarted 4<2",
            "databaseCallStarted 5<4",
            "databaseCallStarted 6<4",
            "databaseCallFinished 5<4 unconfirmed",
            "databaseCallFinished 6<4 unconfirmed",
            "flushFinished 4<2 failed",
            "releaseStarted 7<2",
            "releaseFinished 7<2",
            "transactionAttemptFinished 2<1 rolledBack caused by 4",
            "transactionInvocationFinished 1 failed caused by 2",
        ]
    );
    assert_eq!(
        last(&observed, "transactionAttemptFinished").text(EventField::Phase),
        Some("pre-commit")
    );
}

#[test]
fn a_transaction_dropped_as_it_commits_reports_no_commit() {
    let observed = Observed::answering([Answer::Proceed, Answer::Proceed, Answer::Never]);
    dropped_after(1, observed.writing(3, async |_| Ok::<_, Error>(())));
    assert_eq!(
        observed.transcript_after(&BEGUN),
        [
            "releaseStarted 4<2",
            "releaseFinished 4<2",
            "transactionAttemptFinished 2<1 rolledBack",
            "transactionInvocationFinished 1 failed caused by 2",
        ]
    );
    let attempt = last(&observed, "transactionAttemptFinished");
    assert_eq!(
        texts(&attempt, [EventField::Phase, EventField::Code]),
        [Some("commit"), Some("attempt-rollback-only")]
    );
}

#[test]
fn a_transaction_dropped_once_it_committed_reports_the_commit() {
    let port = ScriptedPort::answering([]).releasing([None]);
    let observed = Observed::over(port);
    dropped_after(2, observed.writing(3, async |_| Ok::<_, Error>(())));
    assert_eq!(
        observed.transcript_after(&BEGUN),
        [
            "releaseStarted 4<2",
            "releaseFinished 4<2",
            "transactionAttemptFinished 2<1 committed",
            "transactionInvocationFinished 1 committed",
        ]
    );
    assert_eq!(
        last(&observed, "releaseFinished").cleanup(),
        Some(NOT_AWAITED)
    );
    assert_eq!(observed.recorder.resource_reports(), []);
    observed.port.settle(suspect());
    assert_eq!(observed.recorder.resource_reports(), [SUSPECT]);
}

#[test]
fn a_transaction_dropped_as_it_rolls_back_reports_what_it_rolled_back_for() {
    let observed = Observed::answering([
        Answer::Proceed,
        Answer::Proceed,
        sqlstate("40P01"),
        Answer::Never,
    ]);
    dropped_after(2, observed.writing(3, async |tx| tx.read().await));
    let attempt = last(&observed, "transactionAttemptFinished");
    assert_eq!(
        attempt.to_string(),
        "transactionAttemptFinished 2<1 rolledBack caused by 4"
    );
    assert_eq!(
        (
            attempt.flag(EventField::RetryEligible),
            attempt.text(EventField::Code)
        ),
        (Some(true), Some("database-statement-failed"))
    );
}

#[test]
fn a_transaction_dropped_as_it_backs_off_is_abandoned_with_no_attempt_to_blame() {
    let port = ScriptedPort::answering([Answer::Proceed, Answer::Proceed, sqlstate("40001")]);
    let observed = Observed::over(port.waiting_forever());
    dropped_after(3, observed.writing(3, async |_| Ok::<_, Error>(())));
    assert_eq!(observed.port.calls().last(), Some(&PortCall::WaitDropped));
    assert_eq!(
        observed.transcript_after(&BEGUN)[2..],
        [
            "transactionAttemptFinished 2<1 rolledBack",
            "transactionInvocationFinished 1 failed",
        ]
    );
    assert_eq!(
        last(&observed, "transactionInvocationFinished").text(EventField::Code),
        Some("attempt-rollback-only")
    );
}

/// How a transaction flushing `amended` accounts at its commit reports its one
/// flush, whose statements `answer` answers.
fn flushed(amended: &[(i64, &'static str)], answer: Answer) -> (Vec<String>, Observed) {
    let observed = Observed::answering([Answer::Proceed, Answer::Proceed, answer]);
    let ended = run(observed.writing(0, async |tx| {
        for (id, field) in amended {
            tx.amend(*id, field).await?;
        }
        Ok::<_, Error>(())
    }));
    ended.unwrap_err();
    let transcript = observed.recorder.transcript();
    let of_flush = |event: &String| event.contains("<4") || event.contains("flushFinished");
    let finished = |event: &String| event.contains("Finished") && of_flush(event);
    let flush = transcript.into_iter().filter(finished).collect();
    let attempt = last(&observed, "transactionAttemptFinished");
    assert_eq!(attempt.text(EventField::Phase), Some("pre-commit"));
    assert_eq!(attempt.count(EventField::CauseActivityId), Some(4));
    (flush, observed)
}

const UNLIKE: [(i64, &str); 2] = [(1, "owner"), (2, "note")];
const ALIKE: [(i64, &str); 2] = [(1, "owner"), (2, "owner")];

#[test]
fn a_count_that_falls_short_is_blamed_on_the_completed_call_that_answered_it() {
    let (flush, observed) = flushed(&UNLIKE[..1], Answer::Count(0));
    assert_eq!(
        flush,
        [
            "databaseCallFinished 5<4 writeCompleted",
            "flushFinished 4<2 failed caused by 5",
        ]
    );
    assert_eq!(
        last(&observed, "databaseCallFinished").count(EventField::AffectedRows),
        Some(0)
    );

    let short = OrderedWriteResult::Complete(vec![
        StatementOutcome::Affected(0),
        StatementOutcome::Failed(database_failure("40P01")),
    ]);
    let (flush, _) = flushed(&UNLIKE, Answer::OrderedWrites(short));
    assert_eq!(
        flush,
        [
            "databaseCallFinished 5<4 writeCompleted",
            "databaseCallFinished 6<4 failed",
            "flushFinished 4<2 failed caused by 5",
        ],
        "the shortfall of the first statement outranks the failure of the second"
    );
}

#[test]
fn a_missing_ordinal_is_blamed_on_its_call_and_an_impossible_one_on_the_flush() {
    let (flush, observed) = flushed(&ALIKE, Answer::Rows(held(&[&[2]])));
    assert_eq!(
        flush,
        [
            "databaseCallFinished 5<4 writeRowsCompleted",
            "flushFinished 4<2 failed caused by 5",
        ]
    );
    assert_eq!(
        last(&observed, "databaseCallFinished").count(EventField::ReturnedRows),
        Some(1)
    );

    let (flush, observed) = flushed(&ALIKE, Answer::Rows(held(&[&[9]])));
    assert_eq!(
        flush,
        [
            "databaseCallFinished 5<4 writeRowsCompleted",
            "flushFinished 4<2 failed",
        ]
    );
    assert_eq!(
        last(&observed, "flushFinished").text(EventField::Code),
        Some("write-result-integrity-violated")
    );
}

#[test]
fn a_failed_write_is_blamed_on_its_call_and_what_follows_it_did_not_run() {
    for alone in [&UNLIKE[..1], &ALIKE] {
        let (flush, _) = flushed(alone, sqlstate("40P01"));
        assert_eq!(
            flush,
            [
                "databaseCallFinished 5<4 failed",
                "flushFinished 4<2 failed caused by 5",
            ]
        );
    }

    let failed = OrderedWriteResult::Complete(vec![
        StatementOutcome::Failed(database_failure("40P01")),
        StatementOutcome::NotExecuted,
    ]);
    let (flush, observed) = flushed(&UNLIKE, Answer::OrderedWrites(failed));
    assert_eq!(
        flush,
        [
            "databaseCallFinished 5<4 failed",
            "databaseCallFinished 6<4 notExecuted",
            "flushFinished 4<2 failed caused by 5",
        ]
    );
    let not_executed = last(&observed, "databaseCallFinished");
    assert_eq!(
        (
            not_executed.count(EventField::AffectedRows),
            not_executed.text(EventField::Message)
        ),
        (None, None)
    );
}

#[test]
fn what_leaves_a_call_unconfirmed_is_the_flush_s_own_failure() {
    let interrupted = OrderedWriteResult::Interrupted {
        confirmed: vec![StatementOutcome::Affected(1)],
        unconfirmed_count: 1,
        unsent_count: 1,
        error: database_failure("08006"),
    };
    let amended = [(1, "owner"), (2, "note"), (3, "owner")];
    let (flush, observed) = flushed(&amended, Answer::OrderedWrites(interrupted));
    assert_eq!(
        flush,
        [
            "databaseCallFinished 5<4 writeCompleted",
            "databaseCallFinished 6<4 unconfirmed",
            "databaseCallFinished 7<4 notExecuted",
            "flushFinished 4<2 failed",
        ]
    );
    let events = observed.recorder.events();
    let unconfirmed = events
        .iter()
        .find(|event| event.text(EventField::Outcome) == Some("unconfirmed"))
        .unwrap();
    assert_eq!(unconfirmed.text(EventField::NativeCode), Some("08006"));
    assert_eq!(
        unconfirmed.text(EventField::Message),
        event(&events, "flushFinished").text(EventField::Message)
    );

    let malformed = OrderedWriteResult::Complete(vec![StatementOutcome::Affected(1)]);
    let (flush, observed) = flushed(&UNLIKE, Answer::OrderedWrites(malformed));
    assert_eq!(
        flush,
        [
            "databaseCallFinished 5<4 unconfirmed",
            "databaseCallFinished 6<4 unconfirmed",
            "flushFinished 4<2 failed",
        ]
    );
    assert_eq!(
        last(&observed, "databaseCallFinished").text(EventField::Code),
        Some("write-result-integrity-violated")
    );
}

/// The answer to a reservation of the block that starts at `first`.
fn reserved(first: i64) -> Answer {
    Answer::Rows(ScriptedRows::Held(vec![vec![
        Value::Int64(first),
        Value::Int64(KeySequence::DEFAULT_BATCH_SIZE),
        Value::Int64(1),
        Value::Int64(i64::MAX),
        Value::Boolean(false),
        Value::String("bigint".to_owned()),
    ]]))
}

#[test]
fn only_a_spent_reservation_is_read_and_on_a_connection_of_its_own() {
    let observed = Observed::answering([
        Answer::Proceed,
        Answer::Proceed,
        Answer::Proceed,
        reserved(1),
    ]);
    run(observed.writing(0, async |tx| {
        for key in 1..=KeySequence::DEFAULT_BATCH_SIZE {
            assert_eq!(tx.next_ticket().await?, Value::Int64(key));
        }
        Ok::<_, Error>(())
    }))
    .unwrap();
    assert_eq!(
        observed.transcript_after(&BEGUN)[..8],
        [
            "readStarted 4<2",
            "acquisitionStarted 5<4",
            "acquisitionFinished 5<4 acquired",
            "databaseCallStarted 6<4",
            "databaseCallFinished 6<4 readCompleted",
            "releaseStarted 7<4",
            "releaseFinished 7<4",
            "readFinished 4<2 completed",
        ]
    );
    let events = observed.recorder.events();
    assert_eq!(events.len(), 16);
    assert_eq!(
        texts(&events[4], [EventField::Target, EventField::Purpose]),
        [Some("sales.Ticket"), Some("reservation")]
    );
    assert_eq!(events[5].text(EventField::Policy), None);
    assert_eq!(events[6].text(EventField::Route), Some("writer"));
}

#[test]
fn a_reservation_reports_the_database_s_failure_and_its_caller_an_exhausted_sequence() {
    let observed = Observed::answering([
        Answer::Proceed,
        Answer::Proceed,
        Answer::Proceed,
        sqlstate("2200H"),
    ]);
    run(observed.writing(0, async |tx| {
        let refused = tx.next_ticket().await.unwrap_err();
        assert_eq!(refused.code(), "key-sequence-exhausted");
        Ok::<_, Error>(())
    }))
    .unwrap();
    let events = observed.recorder.events();
    let read = event(&events, "readFinished");
    assert_eq!(read.to_string(), "readFinished 4<2 failed caused by 6");
    assert_eq!(
        read.text(EventField::Code),
        Some("database-statement-failed")
    );
    assert_eq!(
        last(&observed, "transactionAttemptFinished").to_string(),
        "transactionAttemptFinished 2<1 committed"
    );
}

#[test]
fn a_reservation_with_no_connection_is_blamed_on_its_acquisition() {
    let observed = Observed::answering([Answer::Proceed, Answer::Proceed, sqlstate("08006")]);
    run(observed.writing(0, async |tx| {
        tx.next_ticket().await.unwrap_err();
        Ok::<_, Error>(())
    }))
    .unwrap();
    assert_eq!(
        observed.transcript_after(&BEGUN)[..4],
        [
            "readStarted 4<2",
            "acquisitionStarted 5<4",
            "acquisitionFinished 5<4 failed",
            "readFinished 4<2 failed caused by 5",
        ]
    );
}

#[test]
fn a_write_that_locks_its_row_reads_it_apart_from_any_flush() {
    let row = ScriptedRows::Held(vec![vec![
        Value::Int64(1),
        Value::Null,
        Value::Null,
        Value::Int64(1),
    ]]);
    let observed = Observed::answering([
        Answer::Proceed,
        Answer::Proceed,
        Answer::Pipeline(vec![row]),
        Answer::Count(1),
    ]);
    let locking = optimistic(0).with_concurrency_preference(Concurrency::Locking);
    run(
        observed.transact(AccessMode::ReadWrite, &locking, async |tx| {
            tx.amend(1, "owner").await
        }),
    )
    .unwrap();
    assert_eq!(
        observed.transcript_after(&BEGUN)[..8],
        [
            "readStarted 4<2",
            "databaseCallStarted 5<4",
            "databaseCallFinished 5<4 readCompleted",
            "readFinished 4<2 completed",
            "flushStarted 6<2",
            "databaseCallStarted 7<6",
            "databaseCallFinished 7<6 writeCompleted",
            "flushFinished 6<2 completed",
        ]
    );
    let events = observed.recorder.events();
    assert_eq!(
        texts(&events[4], [EventField::Target, EventField::Purpose]),
        [Some("sales.Account"), Some("row-acquisition")]
    );
}

#[test]
fn a_connection_is_held_from_before_its_transaction_begins() {
    let begins_in = Duration::from_millis(20);
    let observed = Observed::over(ScriptedPort::answering([]).beginning_in(begins_in));
    run(observed.writing(0, async |_| Ok::<_, Error>(()))).unwrap();
    let events = observed.recorder.events();
    let least = Some(begins_in);
    assert!(event(&events, "acquisitionFinished").duration(EventField::Duration) >= least);
    assert!(event(&events, "releaseFinished").duration(EventField::HoldDuration) >= least);
}

/// A provider whose handlers panic on the event at the sequence it holds.
struct PanickingAt(u64);

impl LifecycleProvider for PanickingAt {
    fn open(&self, _: &RootExecution) -> Result<Option<Box<dyn LifecycleHandler>>, BoxError> {
        let sequence = self.0;
        Ok(Some(Box::new(move |event: &ExecutionEvent<'_>| {
            assert!(event.sequence() != sequence, "scripted");
            Ok(())
        })))
    }
}

#[test]
fn a_panic_at_any_event_gives_the_connection_back_and_ends_delivery() {
    let script = || {
        [
            Answer::Proceed,
            Answer::Proceed,
            Answer::Count(1),
            one_order(),
        ]
    };
    let work = async |tx: Transaction<'_>| {
        tx.amend(1, "owner").await?;
        tx.read().await
    };
    let whole = Observed::answering(script());
    run(whole.writing(0, work)).unwrap();
    let events = whole.recorder.transcript();
    assert_eq!(events.len(), 16);
    for panicking in 1..=events.len() {
        let port = ScriptedPort::answering(script());
        let recorder = LifecycleRecorder::default();
        let sequence = u64::try_from(panicking).unwrap();
        let providers: Vec<Box<dyn LifecycleProvider>> =
            vec![Box::new(recorder.clone()), Box::new(PanickingAt(sequence))];
        let observed = Observed {
            runtime: runtime(&port, providers),
            port,
            recorder,
        };
        let unwound = catch_unwind(AssertUnwindSafe(|| run(observed.writing(0, work))));
        unwound.unwrap_err();
        assert_eq!(observed.recorder.transcript(), events[..panicking]);
        let calls = observed.port.calls();
        let begun = calls.contains(&PortCall::Begin);
        let given_back = calls
            .iter()
            .any(|call| matches!(call, PortCall::Finish(_) | PortCall::Release));
        assert_eq!(given_back, begun, "panicking at {panicking}");
        observed.runtime.refuse_reentry().unwrap();
    }
}

/// A recorder whose handlers fail on the event at the sequence it holds, once
/// they recorded it.
struct FailingAt(u64, LifecycleRecorder);

impl LifecycleProvider for FailingAt {
    fn open(&self, root: &RootExecution) -> Result<Option<Box<dyn LifecycleHandler>>, BoxError> {
        let sequence = self.0;
        let recording = self.1.open(root)?;
        Ok(recording.map(|mut recording| {
            Box::new(move |event: &ExecutionEvent<'_>| {
                recording.handle(event)?;
                if event.sequence() == sequence {
                    return Err("scripted".into());
                }
                Ok(())
            }) as Box<dyn LifecycleHandler>
        }))
    }

    fn report_resource(&self, report: &ResourceReport) {
        self.1.report_resource(report);
    }
}

#[test]
fn a_reservation_s_release_under_way_as_the_last_handler_fails_is_waited_on_no_longer() {
    let events_before_the_read = 10;
    let events_of_the_read = [
        "readStarted 8<2",
        "databaseCallStarted 9<8",
        "databaseCallFinished 9<8 readCompleted",
        "readFinished 8<2 completed",
    ];
    for (sequence, received) in (events_before_the_read + 1..).zip(1..=events_of_the_read.len()) {
        let port = ScriptedPort::answering([
            Answer::Proceed,
            Answer::Proceed,
            Answer::Proceed,
            reserved(1),
            one_order(),
        ])
        .releasing([None]);
        let recorder = LifecycleRecorder::default();
        let failing = FailingAt(sequence, recorder.clone());
        let observed = Observed {
            runtime: runtime(&port, vec![Box::new(failing)]),
            port,
            recorder,
        };
        run_woken(observed.writing(0, async |tx| {
            let reading = async {
                while !tx.observed.port.has_running_release() {
                    yielded().await;
                }
                tx.read().await
            };
            let (key, read) = both(tx.next_ticket(), reading).await;
            assert_eq!(key?, Value::Int64(1));
            read
        }))
        .unwrap();
        let transcript = observed.recorder.transcript();
        assert_eq!(transcript[9], "releaseStarted 7<4");
        assert_eq!(transcript[10..], events_of_the_read[..received]);
        assert_eq!(observed.recorder.resource_reports(), []);
        observed.port.settle(suspect());
        assert_eq!(observed.recorder.resource_reports(), [SUSPECT]);
    }
}

/// What a transaction streaming every order told its handlers once it had
/// begun, having amended an account first where `amending`, and what it failed
/// with.
fn failed_stream(amending: bool, answer: Answer) -> (Vec<String>, Error) {
    let observed = Observed::answering([Answer::Proceed, Answer::Proceed, answer]);
    let failure = run(observed.writing(0, async |tx| {
        if amending {
            tx.amend(1, "owner").await?;
        }
        let (stream, first) = tx.stream()?;
        drained(stream, first).await
    }))
    .unwrap_err();
    (observed.transcript_after(&BEGUN), failure)
}

#[test]
fn a_transaction_is_blamed_on_the_stream_whose_page_failed_or_on_the_flush_before_the_page() {
    let (transcript, failure) = failed_stream(false, sqlstate("57014"));
    assert_eq!(failure.code(), "database-statement-failed");
    assert_eq!(
        transcript,
        [
            "streamStarted 4<2",
            "streamBatchStarted 5<4",
            "databaseCallStarted 6<5",
            "databaseCallFinished 6<5 failed",
            "streamBatchFinished 5<4 failed caused by 6",
            "streamFinished 4<2 failed caused by 5",
            "releaseStarted 7<2",
            "releaseFinished 7<2",
            "transactionAttemptFinished 2<1 rolledBack caused by 4",
            "transactionInvocationFinished 1 failed caused by 2",
        ]
    );
    let (transcript, _) = failed_stream(true, sqlstate("57014"));
    assert_eq!(
        transcript[3..],
        [
            "databaseCallFinished 6<5 failed",
            "flushFinished 5<2 failed caused by 6",
            "streamFinished 4<2 failed",
            "releaseStarted 7<2",
            "releaseFinished 7<2",
            "transactionAttemptFinished 2<1 rolledBack caused by 5",
            "transactionInvocationFinished 1 failed caused by 2",
        ]
    );
}

#[test]
fn a_page_a_closure_drops_fails_alone_and_the_attempt_opens_no_other_stream() {
    let observed = Observed::answering([Answer::Proceed, Answer::Proceed, Answer::Never]);
    let failure = run(observed.writing(0, async |tx| {
        let (stream, first) = tx.stream()?;
        dropped_after(1, stream.page(&first));
        drop(stream);
        tx.stream().map(drop)
    }))
    .unwrap_err();
    assert_eq!(failure.code(), "attempt-rollback-only");
    assert_eq!(
        observed.transcript_after(&BEGUN),
        [
            "streamStarted 4<2",
            "streamBatchStarted 5<4",
            "databaseCallStarted 6<5",
            "databaseCallFinished 6<5 failed",
            "streamBatchFinished 5<4 failed caused by 6",
            "streamFinished 4<2 closedEarly",
            "releaseStarted 7<2",
            "releaseFinished 7<2",
            "transactionAttemptFinished 2<1 rolledBack",
            "transactionInvocationFinished 1 failed caused by 2",
        ]
    );
    for ended in ["streamBatchFinished", "transactionAttemptFinished"] {
        assert_eq!(
            last(&observed, ended).text(EventField::Code),
            Some("attempt-rollback-only")
        );
    }
}

#[test]
fn a_transaction_never_polled_is_no_root() {
    let observed = Observed::answering([]);
    drop(observed.writing(0, async |_| Ok::<_, Error>(())));
    assert_eq!(observed.recorder.roots(), []);
}
