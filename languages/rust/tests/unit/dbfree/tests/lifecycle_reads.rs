//! What a standalone read tells its handlers, however it ends, and where what
//! none of them is told goes.

mod observed_reads;
mod scripted_port;

use std::collections::HashSet;
use std::future::Future;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::pin::{Pin, pin};
use std::sync::Arc;
use std::task::{Context, Poll, Waker};

use observed_reads::{answering, held, orders, read, read_orders, runtime};
use parallax_core::{
    AttemptPhase, CellError, CleanupCode, ConnectionAcquisitionError, ConnectionAcquisitionReason,
    ConnectionReleaseDisposition, ConnectionReleaseOutcome, DatabaseCallKind, DatabaseErrorKind,
    DatabaseRuntime, Error, ErrorKind, FlushTrigger, NeutralType, PortError, ReadPolicy,
    ReadPurpose, RootExecution, RootExecutionKind, StandaloneRead,
};
use parallax_lifecycle_recorder::{EventField, FieldValue, LifecycleRecorder, RecordedEvent};
use scripted_port::{
    Answer, SUSPECT, ScriptedPort, dropped_after, run, run_woken, sqlstate, suspect,
};

fn observed(port: &ScriptedPort) -> (LifecycleRecorder, Arc<DatabaseRuntime<()>>) {
    let recorder = LifecycleRecorder::default();
    let runtime = runtime(port, vec![Box::new(recorder.clone())]);
    (recorder, runtime)
}

fn event<'e>(events: &'e [RecordedEvent], transition: &str) -> &'e RecordedEvent {
    events
        .iter()
        .find(|event| event.transition == transition)
        .unwrap()
}

const RELEASED: [&str; 2] = ["releaseStarted 4<1", "releaseFinished 4<1"];

#[test]
fn a_read_shares_a_pipeline_s_time_among_its_calls_and_publishes_once_released() {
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
        recorder.transcript()[3..9],
        [
            "databaseCallStarted 3<1",
            "databaseCallFinished 3<1 readCompleted",
            "databaseCallStarted 4<1",
            "databaseCallStarted 5<1",
            "databaseCallFinished 4<1 readCompleted",
            "databaseCallFinished 5<1 readCompleted",
        ]
    );
    let events = recorder.events();
    let root = recorder.roots()[0].id();
    assert!(events.iter().all(|event| event.execution_id == root));
    let calls = &events[3..9];
    let told = |event: &RecordedEvent| {
        [EventField::Target, EventField::Kind].map(|field| event.text(field).map(str::to_owned))
    };
    let of = |target: &str| [target, "read"].map(|text| Some(text.to_owned()));
    assert_eq!(
        [0, 2, 3].map(|call| told(&calls[call])),
        ["sales.Order", "sales.Item", "sales.Item"].map(of)
    );
    for (started, finished) in [(0, 1), (2, 4), (3, 5)] {
        assert!(calls[started].statement.is_some());
        assert_eq!(calls[started].statement, calls[finished].statement);
    }
    assert_eq!(
        [1, 4, 5].map(|call| {
            let counted = |field| calls[call].count(field);
            [EventField::SharedTimingId, EventField::ReturnedRows].map(counted)
        }),
        [[Some(3), Some(2)], [Some(4), Some(1)], [Some(4), Some(0)]]
    );
    assert_eq!(
        calls[4].duration(EventField::Duration).unwrap(),
        calls[5].duration(EventField::Duration).unwrap()
    );
}

#[test]
fn each_read_is_a_root_of_its_own() {
    let port = ScriptedPort::answering([answering([&[]]), answering([&[]])]);
    let (recorder, runtime) = observed(&port);
    let scope = runtime.using_database_login();
    let operation = StandaloneRead::begin(&scope, ReadPolicy::WriterOnly).unwrap();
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
    let port = ScriptedPort::answering([Answer::Proceed, sqlstate("40P01")]);
    let (recorder, runtime) = observed(&port);
    let failure = run(read_orders(&runtime)).unwrap_err();
    assert_eq!(failure.kind(), ErrorKind::Database);
    let transcript = recorder.transcript();
    assert_eq!(transcript[4], "databaseCallFinished 3<1 failed");
    assert_eq!(transcript[5..7], RELEASED);
    assert_eq!(transcript[7], "readFinished 1 failed caused by 3");
    let events = recorder.events();
    let (call, read) = (&events[4], &events[7]);
    assert_eq!(
        call.text(EventField::Category),
        Some(DatabaseErrorKind::Deadlock.name())
    );
    assert_eq!(call.text(EventField::NativeCode), Some("40P01"));
    assert_eq!(call.text(EventField::Type), Some("parallax::Error"));
    assert_eq!(
        call.text(EventField::Code),
        Some("database-statement-failed")
    );
    assert_eq!(call.text(EventField::Message), Some(&*failure.to_string()));
    for field in [
        EventField::Type,
        EventField::Code,
        EventField::Message,
        EventField::CauseChain,
    ] {
        assert_eq!(call.text(field), read.text(field));
    }
}

#[test]
fn a_field_read_as_another_type_panics_whether_or_not_the_event_carries_it() {
    let port = ScriptedPort::answering([answering([&[]])]);
    let (recorder, runtime) = observed(&port);
    run(read_orders(&runtime)).unwrap();
    let started = &recorder.events()[0];
    let panics = |read: &dyn Fn() -> bool| catch_unwind(AssertUnwindSafe(read)).is_err();
    assert_eq!(started.text(EventField::Target), Some("sales.Order"));
    assert!(panics(&|| started.count(EventField::Target).is_some()));
    assert_eq!(started.count(EventField::BatchSize), None);
    assert!(panics(&|| started.text(EventField::BatchSize).is_some()));
    let mut mistyped = started.clone();
    let target = FieldValue::Count(1);
    mistyped.fields.insert(EventField::Target, target);
    assert!(panics(&|| mistyped.text(EventField::Target).is_some()));
}

#[test]
fn a_failed_pipeline_fails_each_call_and_the_read_names_the_last() {
    let port = ScriptedPort::answering([answering([&[&[1]]]), sqlstate("40P01")]);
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
    let unavailable =
        ConnectionAcquisitionError::new(ConnectionAcquisitionReason::Unavailable, None);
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
        assert_eq!(failed.text(EventField::Reason), Some(reason));
        assert_eq!(failed.text(EventField::Route), Some("writer"));
        assert_eq!(
            failed.cleanup(),
            Some((
                ConnectionReleaseDisposition::Invalidated,
                &[CleanupCode::Suspect][..]
            ))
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
        Some((
            ConnectionReleaseDisposition::Invalidated,
            &[CleanupCode::Suspect][..]
        ))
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
            port.settle(ConnectionReleaseOutcome::returned());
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
        assert_eq!(abandoned.text(EventField::Code), Some("read-abandoned"));
    }
    assert_eq!(
        event(&events, "releaseFinished").cleanup(),
        Some((ConnectionReleaseDisposition::Returned, &[][..]))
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
    assert_eq!(failed.text(EventField::Reason), Some("preparation-failed"));
    assert_eq!(failed.text(EventField::Code), Some("read-abandoned"));
    assert_eq!(
        (failed.text(EventField::Route), failed.cleanup()),
        (None, None)
    );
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
            ConnectionReleaseDisposition::Unconfirmed,
            &[CleanupCode::NotAwaited][..]
        ))
    );
    assert_eq!(events[7].text(EventField::Code), Some("read-abandoned"));
    assert_eq!(recorder.resource_reports(), []);
    port.settle(suspect());
    assert_eq!(recorder.resource_reports(), [SUSPECT]);
    assert_eq!(recorder.events().len(), 8);
}

#[test]
fn a_read_dropped_after_its_call_failed_reports_that_failure() {
    let port = ScriptedPort::answering([Answer::Proceed, sqlstate("40P01")]).releasing([None]);
    let (recorder, runtime) = observed(&port);
    dropped_after(3, read_orders(&runtime));
    let events = recorder.events();
    let read = events.last().unwrap();
    assert_eq!(read.to_string(), "readFinished 1 failed caused by 3");
    assert_eq!(
        read.text(EventField::Code),
        Some("database-statement-failed")
    );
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
        Some((
            ConnectionReleaseDisposition::Invalidated,
            &[CleanupCode::Suspect][..]
        ))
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
    assert_eq!(recorder.resource_reports(), [SUSPECT]);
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
