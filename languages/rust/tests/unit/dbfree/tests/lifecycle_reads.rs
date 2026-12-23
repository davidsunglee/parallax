//! What a standalone read tells its handlers, however it ends, and where what
//! none of them is told goes.

mod observed_reads;
mod scripted_port;

use std::collections::HashSet;
use std::future::Future;
use std::pin::{Pin, pin};
use std::sync::Arc;
use std::task::{Context, Poll, Waker};

use observed_reads::{answering, held, orders, read, read_orders, runtime};
use parallax_core::{
    AcquisitionError, AcquisitionReason, AttemptPhase, Category, CellError, CleanupCode,
    CleanupOccasion, DatabaseCallKind, DatabaseError, Dialect, Error, ErrorKind, FlushTrigger,
    NativeFailure, NeutralType, PortError, ReadPolicy, ReadPurpose, ReleaseDisposition,
    ReleaseOutcome, ResourceReport, RootExecution, RootExecutionKind, Runtime, StandaloneRead,
    Statement,
};
use parallax_lifecycle_recorder::{LifecycleRecorder, RecordedEvent};
use scripted_port::{Answer, ScriptedPort, run, run_woken};

fn observed(port: &ScriptedPort) -> (LifecycleRecorder, Arc<Runtime<()>>) {
    let recorder = LifecycleRecorder::default();
    let runtime = runtime(port, vec![Box::new(recorder.clone())]);
    (recorder, runtime)
}

/// Polls `future` `count` times and drops it unfinished.
fn dropped_after<F: Future>(count: usize, future: F) {
    let mut future = pin!(future);
    for _ in 0..count {
        let polled = future
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()));
        assert!(polled.is_pending());
    }
}

fn event<'e>(events: &'e [RecordedEvent], transition: &str) -> &'e RecordedEvent {
    events
        .iter()
        .find(|event| event.transition == transition)
        .unwrap()
}

fn suspect() -> ReleaseOutcome {
    ReleaseOutcome::invalidated(CleanupCode::Suspect.into())
}

fn cleaned_up(code: CleanupCode) -> ResourceReport {
    ResourceReport::Cleanup {
        occasion: CleanupOccasion::Operation,
        code,
    }
}

fn deadlock() -> PortError {
    PortError::Database(DatabaseError::classify(
        &Dialect::POSTGRES,
        NativeFailure {
            code: Some("40P01"),
            message: "scripted",
            constraint: None,
            schema: None,
            table: None,
        },
    ))
}

const RELEASED: [&str; 2] = ["releaseStarted 4<1", "releaseFinished 4<1"];

#[test]
fn a_read_reports_its_connection_each_pipeline_and_its_publication() {
    let port = ScriptedPort::answering([answering([&[&[1], &[2]]]), answering([&[&[10, 1]], &[]])]);
    let (recorder, runtime) = observed(&port);
    let before = recorder.clone();
    run(read(&runtime, &["items", "notes"], || {
        assert_eq!(
            before.events().last().unwrap().transition,
            "releaseFinished"
        );
        Ok(())
    }))
    .unwrap();
    assert_eq!(
        recorder.transcript(),
        [
            "readStarted 1",
            "acquisitionStarted 2<1",
            "acquisitionFinished 2<1 acquired",
            "databaseCallStarted 3<1",
            "databaseCallFinished 3<1 readCompleted",
            "databaseCallStarted 4<1",
            "databaseCallStarted 5<1",
            "databaseCallFinished 4<1 readCompleted",
            "databaseCallFinished 5<1 readCompleted",
            "releaseStarted 6<1",
            "releaseFinished 6<1",
            "readFinished 1 completed",
        ]
    );
    let events = recorder.events();
    let sequences: Vec<u64> = events.iter().map(|event| event.sequence).collect();
    assert_eq!(sequences, (1..=12).collect::<Vec<u64>>());
    let [root] = &recorder.roots()[..] else {
        panic!("one read is one root");
    };
    assert_eq!(root.kind(), RootExecutionKind::Read);
    assert!(events.iter().all(|event| event.execution_id == root.id()));
}

/// The fields of each event of `events` that `names` names and it has.
fn fields<'e>(events: &'e [RecordedEvent], names: &[&'static str]) -> Vec<Vec<&'e str>> {
    let of = |event: &'e RecordedEvent| names.iter().filter_map(|name| event.field(name)).collect();
    events.iter().map(of).collect()
}

#[test]
fn each_event_of_a_read_carries_what_it_states() {
    let port = ScriptedPort::answering([answering([&[&[1], &[2]]]), answering([&[&[10, 1]], &[]])]);
    let (recorder, runtime) = observed(&port);
    run(read(&runtime, &["items", "notes"], || Ok(()))).unwrap();
    let events = recorder.events();
    assert_eq!(
        fields(
            &events[..3],
            &["target", "purpose", "edition", "policy", "route"]
        ),
        [
            vec!["sales.Order", "wire", "scripted"],
            vec!["writer-only"],
            vec!["writer"]
        ]
    );
    let started = ["target", "kind"];
    assert_eq!(fields(&events[3..4], &started), [["sales.Order", "read"]]);
    assert_eq!(fields(&events[5..7], &started), [["sales.Item", "read"]; 2]);
    let statements = |events: &[RecordedEvent]| -> Vec<Statement> {
        let presented = events.iter().map(|event| event.statement.clone());
        presented.collect::<Option<_>>().unwrap()
    };
    assert_eq!(statements(&events[3..4]), statements(&events[4..5]));
    assert_eq!(statements(&events[5..7]), statements(&events[7..9]));
    assert_eq!(
        [4, 7, 8].map(|call| {
            let counted = |name| events[call].count(name);
            ["sharedTimingId", "returnedRows"].map(counted)
        }),
        [[Some(3), Some(2)], [Some(4), Some(1)], [Some(4), Some(0)]]
    );
    assert_eq!(events[7].fields["duration"], events[8].fields["duration"]);
    assert_eq!(
        events[10].cleanup(),
        Some((ReleaseDisposition::Returned, &[][..]))
    );
    assert!(events[10].duration("holdDuration") >= events[10].duration("duration"));
}

#[test]
fn each_read_is_a_root_of_its_own() {
    let port = ScriptedPort::answering([answering([&[]]), answering([&[]])]);
    let (recorder, runtime) = observed(&port);
    let authority = runtime.database_login_authority();
    let operation = StandaloneRead::begin(&runtime, &authority, ReadPolicy::WriterOnly).unwrap();
    let plan = orders(&runtime, &[]);
    for _ in 0..2 {
        run(operation.read(&plan, ReadPurpose::Typed, |_, _| Ok(()))).unwrap();
    }
    let [first, second] = &recorder.roots()[..] else {
        panic!("two reads are two roots");
    };
    assert_ne!(first.id(), second.id());
    let started = recorder
        .events()
        .into_iter()
        .filter(|event| event.sequence == 1);
    assert_eq!(started.count(), 2);
}

#[test]
fn an_execution_is_identified_by_a_random_version_4_uuid() {
    let port = ScriptedPort::answering((0..64).map(|_| answering([&[]])));
    let (recorder, runtime) = observed(&port);
    for _ in 0..64 {
        run(read_orders(&runtime)).unwrap();
    }
    let ids: HashSet<_> = recorder.roots().iter().map(RootExecution::id).collect();
    assert_eq!(ids.len(), 64);
    for id in ids {
        let bytes = id.as_uuid().as_bytes();
        assert_eq!((bytes[6] >> 4, bytes[8] >> 6), (4, 0b10), "{id}");
        assert_eq!(id.to_string(), id.as_uuid().to_string());
    }
}

#[test]
fn a_failed_call_fails_the_read_that_names_it_and_its_connection_is_released() {
    let port = ScriptedPort::answering([Answer::Proceed, Answer::Failure(deadlock())]);
    let (recorder, runtime) = observed(&port);
    let failure = run(read_orders(&runtime)).unwrap_err();
    assert_eq!(failure.kind(), ErrorKind::Database);
    let transcript = recorder.transcript();
    assert_eq!(transcript[4], "databaseCallFinished 3<1 failed");
    assert_eq!(transcript[5..7], RELEASED);
    assert_eq!(transcript[7], "readFinished 1 failed caused by 3");
    let events = recorder.events();
    let (call, read) = (&events[4], &events[7]);
    assert_eq!(call.field("category"), Some(Category::Deadlock.name()));
    assert_eq!(call.field("nativeCode"), Some("40P01"));
    assert_eq!(call.field("type"), Some("parallax::Error"));
    assert_eq!(call.field("code"), Some("database-statement-failed"));
    assert_eq!(call.field("message"), Some(&*failure.to_string()));
    for field in ["type", "code", "message", "causeChain"] {
        assert_eq!(call.field(field), read.field(field));
    }
}

#[test]
fn a_failed_pipeline_fails_each_call_and_the_read_names_the_last() {
    let port = ScriptedPort::answering([answering([&[&[1]]]), Answer::Failure(deadlock())]);
    let (recorder, runtime) = observed(&port);
    run(read(&runtime, &["items", "notes"], || unreachable!())).unwrap_err();
    let transcript = recorder.transcript();
    assert_eq!(
        transcript[7..9],
        [
            "databaseCallFinished 4<1 failed",
            "databaseCallFinished 5<1 failed"
        ]
    );
    assert_eq!(
        transcript.last().unwrap(),
        "readFinished 1 failed caused by 5"
    );
}

#[test]
fn a_pipeline_that_does_not_answer_each_statement_fails_every_call() {
    for answers in [vec![held(&[])], vec![held(&[]), held(&[]), held(&[])]] {
        let answered = answers.len();
        let port = ScriptedPort::answering([answering([&[&[1]]]), Answer::Miscounted(answers)]);
        let (recorder, runtime) = observed(&port);
        let failure = run(read(&runtime, &["items", "notes"], || unreachable!())).unwrap_err();
        assert_eq!(
            (failure.kind(), failure.code()),
            (ErrorKind::Internal, "read-result-integrity-violated")
        );
        assert!(
            failure
                .to_string()
                .ends_with(&format!("answers {answered} result sets for 2 statements"))
        );
        let failed = recorder.transcript();
        assert_eq!(failed[7], "databaseCallFinished 4<1 failed");
        assert_eq!(failed[8], "databaseCallFinished 5<1 failed");
        assert_eq!(failed.last().unwrap(), "readFinished 1 failed caused by 5");
    }
}

#[test]
fn a_failure_after_the_calls_is_the_read_s_own() {
    let port = ScriptedPort::answering([answering([&[&[1]]])]);
    let (recorder, runtime) = observed(&port);
    let refused = Error::new(ErrorKind::InvalidData, "unpublishable", "scripted");
    let failure = run(read(&runtime, &[], || Err(refused.clone()))).unwrap_err();
    assert_eq!(failure.code(), "unpublishable");
    let transcript = recorder.transcript();
    assert_eq!(transcript[5..7], RELEASED);
    assert_eq!(transcript[7], "readFinished 1 failed");
}

#[test]
fn a_failed_acquisition_fails_the_read_and_reports_the_connection_it_took_once() {
    let unavailable = AcquisitionError::new(AcquisitionReason::Unavailable, None);
    let cases = [
        (PortError::Acquisition(unavailable), "unavailable"),
        (
            PortError::Cell(CellError::new(0, NeutralType::Int64, "scripted")),
            "preparation-failed",
        ),
    ];
    for (error, reason) in cases {
        let port = ScriptedPort::answering([Answer::Unacquired(error, suspect())]);
        let (recorder, runtime) = observed(&port);
        run(read_orders(&runtime)).unwrap_err();
        assert_eq!(
            recorder.transcript(),
            [
                "readStarted 1",
                "acquisitionStarted 2<1",
                "acquisitionFinished 2<1 failed",
                "readFinished 1 failed caused by 2",
            ]
        );
        let events = recorder.events();
        let failed = event(&events, "acquisitionFinished");
        assert_eq!(failed.field("reason"), Some(reason));
        assert_eq!(failed.field("route"), Some("writer"));
        assert_eq!(
            failed.cleanup(),
            Some((ReleaseDisposition::Invalidated, &[CleanupCode::Suspect][..]))
        );
        assert_eq!(recorder.resource_reports(), []);
    }
}

#[test]
fn an_observed_read_waits_for_its_release_before_it_publishes() {
    let port = ScriptedPort::answering([answering([&[&[1]]])]).releasing([None]);
    let (recorder, runtime) = observed(&port);
    let mut published = false;
    {
        let reading = read(&runtime, &[], || {
            published = true;
            Ok(())
        });
        let mut reading = pin!(reading);
        let mut context = Context::from_waker(Waker::noop());
        for _ in 0..4 {
            assert!(reading.as_mut().poll(&mut context).is_pending());
        }
        assert_eq!(recorder.transcript().last().unwrap(), "releaseStarted 4<1");
        port.settle(suspect());
        assert_eq!(
            reading.poll(&mut context).map(|read| read.is_ok()),
            Poll::Ready(true)
        );
    }
    assert!(published);
    let events = recorder.events();
    assert_eq!(
        event(&events, "releaseFinished").cleanup(),
        Some((ReleaseDisposition::Invalidated, &[CleanupCode::Suspect][..]))
    );
    assert_eq!(
        events.last().unwrap().to_string(),
        "readFinished 1 completed"
    );
    assert_eq!(recorder.resource_reports(), []);
}

/// Completes once `release` is settled by the first poll of this future.
async fn settling(port: ScriptedPort, reading: impl Future<Output = Result<(), Error>>) {
    let mut reading = pin!(reading);
    let mut settled = false;
    std::future::poll_fn(|context| {
        let polled = reading.as_mut().poll(context);
        if polled.is_pending() && !settled && port.has_running_release() {
            settled = true;
            port.settle(ReleaseOutcome::returned());
        }
        polled
    })
    .await
    .unwrap();
}

#[test]
fn a_release_that_settles_wakes_the_read_waiting_on_it() {
    let port = ScriptedPort::answering([answering([&[&[1]]])]).releasing([None]);
    let (recorder, runtime) = observed(&port);
    run_woken(settling(port.clone(), read_orders(&runtime)));
    assert_eq!(
        recorder.transcript().last().unwrap(),
        "readFinished 1 completed"
    );
}

#[test]
fn a_read_dropped_while_its_statements_run_finishes_each_activity() {
    let port = ScriptedPort::answering([answering([&[&[1]]]), Answer::Never]);
    let (recorder, runtime) = observed(&port);
    dropped_after(3, read(&runtime, &["items", "notes"], || unreachable!()));
    assert_eq!(
        recorder.transcript()[5..],
        [
            "databaseCallStarted 4<1",
            "databaseCallStarted 5<1",
            "databaseCallFinished 4<1 failed",
            "databaseCallFinished 5<1 failed",
            "releaseStarted 6<1",
            "releaseFinished 6<1",
            "readFinished 1 failed caused by 5",
        ]
    );
    let events = recorder.events();
    for abandoned in [&events[7], events.last().unwrap()] {
        assert_eq!(abandoned.field("code"), Some("read-abandoned"));
    }
    assert_eq!(
        event(&events, "releaseFinished").cleanup(),
        Some((ReleaseDisposition::Returned, &[][..]))
    );
}

#[test]
fn a_read_dropped_while_it_acquires_finishes_the_acquisition_and_releases_nothing() {
    let port = ScriptedPort::answering([Answer::Never]);
    let (recorder, runtime) = observed(&port);
    dropped_after(1, read_orders(&runtime));
    assert_eq!(
        recorder.transcript(),
        [
            "readStarted 1",
            "acquisitionStarted 2<1",
            "acquisitionFinished 2<1 failed",
            "readFinished 1 failed caused by 2",
        ]
    );
    let events = recorder.events();
    let failed = event(&events, "acquisitionFinished");
    assert_eq!(failed.field("reason"), Some("preparation-failed"));
    assert_eq!(failed.field("code"), Some("read-abandoned"));
    assert_eq!((failed.field("route"), failed.cleanup()), (None, None));
}

#[test]
fn a_read_dropped_while_its_release_runs_reports_it_not_awaited_and_its_problem_later() {
    let port = ScriptedPort::answering([answering([&[&[1]]])]).releasing([None]);
    let (recorder, runtime) = observed(&port);
    dropped_after(3, read_orders(&runtime));
    let transcript = recorder.transcript();
    assert_eq!(transcript[5..7], RELEASED);
    assert_eq!(transcript[7], "readFinished 1 failed");
    let events = recorder.events();
    assert_eq!(
        events[6].cleanup(),
        Some((
            ReleaseDisposition::Unconfirmed,
            &[CleanupCode::NotAwaited][..]
        ))
    );
    assert_eq!(events[7].field("code"), Some("read-abandoned"));
    assert_eq!(recorder.resource_reports(), []);
    port.settle(suspect());
    assert_eq!(
        recorder.resource_reports(),
        [cleaned_up(CleanupCode::Suspect)]
    );
    assert_eq!(recorder.events().len(), 8);
}

#[test]
fn a_read_dropped_after_its_call_failed_reports_that_failure() {
    let port =
        ScriptedPort::answering([Answer::Proceed, Answer::Failure(deadlock())]).releasing([None]);
    let (recorder, runtime) = observed(&port);
    dropped_after(3, read_orders(&runtime));
    let events = recorder.events();
    let read = events.last().unwrap();
    assert_eq!(read.to_string(), "readFinished 1 failed caused by 3");
    assert_eq!(read.field("code"), Some("database-statement-failed"));
}

#[test]
fn a_dropped_read_s_release_that_settled_reports_its_outcome() {
    let port = ScriptedPort::answering([answering([&[&[1]]])]).releasing([None]);
    let (recorder, runtime) = observed(&port);
    {
        let mut reading: Pin<Box<dyn Future<Output = _>>> = Box::pin(read_orders(&runtime));
        let mut context = Context::from_waker(Waker::noop());
        for _ in 0..3 {
            assert!(reading.as_mut().poll(&mut context).is_pending());
        }
        port.settle(suspect());
    }
    let events = recorder.events();
    assert_eq!(
        event(&events, "releaseFinished").cleanup(),
        Some((ReleaseDisposition::Invalidated, &[CleanupCode::Suspect][..]))
    );
    assert_eq!(recorder.resource_reports(), []);
}

#[test]
fn a_read_never_polled_is_no_root() {
    let port = ScriptedPort::answering([]);
    let (recorder, runtime) = observed(&port);
    drop(read_orders(&runtime));
    assert_eq!(recorder.roots(), []);
}

#[test]
fn a_release_outliving_its_root_reports_its_problem_to_the_provider() {
    let port = ScriptedPort::answering([answering([&[&[1]]])]).releasing([None]);
    let (recorder, runtime) = observed(&port);
    dropped_after(3, read_orders(&runtime));
    drop(runtime);
    port.settle(suspect());
    assert_eq!(
        recorder.resource_reports(),
        [cleaned_up(CleanupCode::Suspect)]
    );
}

#[test]
fn each_vocabulary_is_spelled_as_core_spells_it() {
    assert_eq!(
        [
            RootExecutionKind::Read,
            RootExecutionKind::TransactionInvocation,
            RootExecutionKind::Stream
        ]
        .map(RootExecutionKind::name),
        ["read", "transaction-invocation", "stream"]
    );
    assert_eq!(
        [
            ReadPurpose::Typed,
            ReadPurpose::Wire,
            ReadPurpose::RowAcquisition,
            ReadPurpose::Reservation
        ]
        .map(ReadPurpose::name),
        ["typed", "wire", "row-acquisition", "reservation"]
    );
    assert_eq!(
        [DatabaseCallKind::Read, DatabaseCallKind::Write].map(DatabaseCallKind::name),
        ["read", "write"]
    );
    assert_eq!(
        [
            FlushTrigger::ReadDependency,
            FlushTrigger::PredicateWrite,
            FlushTrigger::PreCommit
        ]
        .map(FlushTrigger::name),
        ["read-dependency", "predicate-write", "pre-commit"]
    );
    assert_eq!(
        [
            AttemptPhase::Callback,
            AttemptPhase::PreCommit,
            AttemptPhase::Commit
        ]
        .map(AttemptPhase::name),
        ["callback", "pre-commit", "commit"]
    );
}
