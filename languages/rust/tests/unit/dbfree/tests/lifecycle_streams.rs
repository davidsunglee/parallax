//! What a standalone stream tells its handlers: each page with a connection of
//! its own, and how the stream ends, dropped ones included.

mod observed_reads;
mod scripted_port;

use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Waker};

use observed_reads::{answering, orders, page_of, runtime, stream_orders};
use parallax_core::{
    AcquisitionError, AcquisitionReason, CellError, CleanupCode, CleanupOccasion, Error, ErrorKind,
    NeutralType, PortError, ReadPolicy, ReadPurpose, ReleaseOutcome, ResourceReport, RootExecution,
    RootExecutionKind, Runtime, StandaloneRead,
};
use parallax_lifecycle_recorder::{LifecycleRecorder, RecordedEvent};
use scripted_port::{Answer, PortCall, ScriptedPort, run, run_woken};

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

fn unreadable() -> Answer {
    Answer::Failure(PortError::Cell(CellError::new(
        0,
        NeutralType::Int64,
        "scripted",
    )))
}

fn suspect() -> ReleaseOutcome {
    ReleaseOutcome::invalidated(CleanupCode::Suspect.into())
}

/// The last event, and that before it.
fn ending(recorder: &LifecycleRecorder) -> [RecordedEvent; 2] {
    let events = recorder.events();
    events.last_chunk().unwrap().clone()
}

/// The events of a stream's first page of one statement.
const FIRST_PAGE: [&str; 9] = [
    "streamStarted 1",
    "streamBatchStarted 2<1",
    "acquisitionStarted 3<2",
    "acquisitionFinished 3<2 acquired",
    "databaseCallStarted 4<2",
    "databaseCallFinished 4<2 readCompleted",
    "releaseStarted 5<2",
    "releaseFinished 5<2",
    "streamBatchFinished 2<1 completed",
];

#[test]
fn a_stream_reports_each_page_apart_and_ends_once_it_is_exhausted() {
    let port = ScriptedPort::answering([
        page_of(&[1, 2, 3]),
        answering([&[&[10, 1], &[20, 2]]]),
        page_of(&[3]),
        answering([&[]]),
    ]);
    let (recorder, runtime) = observed(&port);
    run(stream_orders(&runtime, &["items"], 2)).unwrap();
    assert_eq!(
        recorder.transcript(),
        [
            "streamStarted 1",
            "streamBatchStarted 2<1",
            "acquisitionStarted 3<2",
            "acquisitionFinished 3<2 acquired",
            "databaseCallStarted 4<2",
            "databaseCallFinished 4<2 readCompleted",
            "databaseCallStarted 5<2",
            "databaseCallFinished 5<2 readCompleted",
            "releaseStarted 6<2",
            "releaseFinished 6<2",
            "streamBatchFinished 2<1 completed",
            "streamBatchStarted 7<1",
            "acquisitionStarted 8<7",
            "acquisitionFinished 8<7 acquired",
            "databaseCallStarted 9<7",
            "databaseCallFinished 9<7 readCompleted",
            "databaseCallStarted 10<7",
            "databaseCallFinished 10<7 readCompleted",
            "releaseStarted 11<7",
            "releaseFinished 11<7",
            "streamBatchFinished 7<1 completed",
            "streamFinished 1 exhausted",
        ]
    );
    let events = recorder.events();
    let started = ["target", "purpose", "batchSize", "edition"].map(|name| events[0].field(name));
    assert_eq!(
        started,
        [
            Some("sales.Order"),
            Some("wire"),
            Some("2"),
            Some("scripted")
        ]
    );
    assert_eq!(events[2].field("policy"), Some("WriterOnly"));
    let returned = |index: usize| events[index].field("returnedRows");
    assert_eq!([returned(5), returned(7)], [Some("3"), Some("2")]);
    assert_eq!([returned(15), returned(17)], [Some("1"), Some("0")]);
    let kinds: Vec<_> = recorder.roots().iter().map(RootExecution::kind).collect();
    assert_eq!(kinds, [RootExecutionKind::Stream]);
}

#[test]
fn a_page_with_no_root_is_a_completed_batch() {
    let port = ScriptedPort::answering([page_of(&[])]);
    let (recorder, runtime) = observed(&port);
    run(stream_orders(&runtime, &[], 1)).unwrap();
    let transcript = recorder.transcript();
    assert_eq!(transcript[..9], FIRST_PAGE);
    assert_eq!(transcript[9..], ["streamFinished 1 exhausted"]);
}

#[test]
fn a_failed_statement_fails_its_page_and_that_the_stream() {
    let port = ScriptedPort::answering([page_of(&[1, 2]), Answer::Proceed, unreadable()]);
    let (recorder, runtime) = observed(&port);
    let failure = run(stream_orders(&runtime, &[], 1)).unwrap_err();
    let transcript = recorder.transcript();
    assert_eq!(transcript[..9], FIRST_PAGE);
    assert_eq!(
        transcript[9..],
        [
            "streamBatchStarted 6<1",
            "acquisitionStarted 7<6",
            "acquisitionFinished 7<6 acquired",
            "databaseCallStarted 8<6",
            "databaseCallFinished 8<6 failed",
            "releaseStarted 9<6",
            "releaseFinished 9<6",
            "streamBatchFinished 6<1 failed caused by 8",
            "streamFinished 1 failed caused by 6",
        ]
    );
    for ended in ending(&recorder) {
        assert_eq!(ended.field("code"), Some(failure.code()));
    }
}

#[test]
fn a_page_that_gets_no_connection_fails_on_its_acquisition_and_releases_nothing() {
    let refused = AcquisitionError::new(AcquisitionReason::Timeout, None);
    let port = ScriptedPort::answering([Answer::Unacquired(
        PortError::Acquisition(refused),
        suspect(),
    )]);
    let (recorder, runtime) = observed(&port);
    run(stream_orders(&runtime, &[], 1)).unwrap_err();
    assert_eq!(
        recorder.transcript()[2..],
        [
            "acquisitionStarted 3<2",
            "acquisitionFinished 3<2 failed",
            "streamBatchFinished 2<1 failed caused by 3",
            "streamFinished 1 failed caused by 2",
        ]
    );
    let acquisition = &recorder.events()[3];
    assert_eq!(
        acquisition.field("cleanup"),
        Some("Invalidated inspect/suspect")
    );
    assert_eq!(recorder.resource_reports(), []);
}

#[test]
fn a_page_that_nothing_may_follow_leaves_the_failure_to_the_stream() {
    let port = ScriptedPort::answering([page_of(&[1, 2, 2])]);
    let (recorder, runtime) = observed(&port);
    let failure = run(stream_orders(&runtime, &[], 2)).unwrap_err();
    assert_eq!(failure.kind(), ErrorKind::InvalidData);
    let [batch, stream] = ending(&recorder);
    assert_eq!(batch.to_string(), "streamBatchFinished 2<1 completed");
    assert_eq!(stream.to_string(), "streamFinished 1 failed");
    assert_eq!(stream.field("code"), Some(failure.code()));
}

/// What a stream dropped after `polls` told its handler from the start of its
/// first page's `skipped` event on.
fn abandoned(
    port: &ScriptedPort,
    polls: usize,
    skipped: usize,
) -> (Vec<String>, LifecycleRecorder) {
    let (recorder, runtime) = observed(port);
    dropped_after(polls, stream_orders(&runtime, &[], 1));
    let rest = recorder.transcript().split_off(skipped);
    let [batch, stream] = ending(&recorder);
    assert_eq!(batch.field("code"), Some("stream-abandoned"));
    assert_eq!(stream.to_string(), "streamFinished 1 closedEarly");
    (rest, recorder)
}

#[test]
fn a_stream_dropped_in_a_page_fails_the_page_and_is_closed_early() {
    let running = ScriptedPort::answering([Answer::Proceed, Answer::Never]);
    let (rest, _) = abandoned(&running, 1, 4);
    assert_eq!(
        rest,
        [
            "databaseCallStarted 4<2",
            "databaseCallFinished 4<2 failed",
            "releaseStarted 5<2",
            "releaseFinished 5<2",
            "streamBatchFinished 2<1 failed caused by 4",
            "streamFinished 1 closedEarly",
        ]
    );
    assert_eq!(running.calls().last(), Some(&PortCall::Release));

    let (rest, recorder) = abandoned(&ScriptedPort::answering([Answer::Never]), 1, 2);
    assert_eq!(
        rest,
        [
            "acquisitionStarted 3<2",
            "acquisitionFinished 3<2 failed",
            "streamBatchFinished 2<1 failed caused by 3",
            "streamFinished 1 closedEarly",
        ]
    );
    assert_eq!(
        recorder.events()[3].field("reason"),
        Some("PreparationFailed")
    );

    let releasing = ScriptedPort::answering([page_of(&[1, 2])]).releasing([None]);
    let (rest, recorder) = abandoned(&releasing, 3, 6);
    assert_eq!(
        rest,
        [
            "releaseStarted 5<2",
            "releaseFinished 5<2",
            "streamBatchFinished 2<1 failed",
            "streamFinished 1 closedEarly",
        ]
    );
    assert_eq!(
        recorder.events()[7].field("cleanup"),
        Some("Unconfirmed inspect/not-awaited")
    );
    assert_eq!(recorder.resource_reports(), []);
    releasing.settle(suspect());
    assert_eq!(
        recorder.resource_reports(),
        [ResourceReport::Cleanup {
            occasion: CleanupOccasion::Operation,
            code: CleanupCode::Suspect,
        }]
    );
}

#[test]
fn an_observed_page_waits_for_its_release_before_it_is_handed_out() {
    let port = ScriptedPort::answering([page_of(&[1])]).releasing([None]);
    let (recorder, runtime) = observed(&port);
    let settling = async {
        while !port.has_running_release() {
            scripted_port::yielded().await;
        }
        assert_eq!(recorder.transcript().last().unwrap(), "releaseStarted 5<2");
        port.settle(ReleaseOutcome::returned());
    };
    let (settled, streamed) = run_woken(scripted_port::both(
        settling,
        stream_orders(&runtime, &[], 1),
    ));
    assert_eq!((settled, streamed.is_ok()), ((), true));
    assert_eq!(
        recorder.transcript().last().unwrap(),
        "streamFinished 1 exhausted"
    );
}

#[test]
fn a_stream_that_never_starts_or_is_refused_is_no_root() {
    let (recorder, runtime) = observed(&ScriptedPort::answering([]));
    drop(stream_orders(&runtime, &[], 1));
    let authority = runtime.database_login_authority();
    let read = StandaloneRead::begin(&runtime, &authority, ReadPolicy::WriterOnly).unwrap();
    let refused = read.stream(orders(&runtime, &[]), 0, ReadPurpose::Typed);
    let refusal: Error = refused.map(drop).unwrap_err();
    assert_eq!(refusal.code(), "query-clause-invalid");
    assert_eq!(recorder.roots(), []);
}

#[test]
fn a_stream_let_go_between_pages_is_closed_early_with_no_page_to_blame() {
    let (recorder, runtime) = observed(&ScriptedPort::answering([page_of(&[1, 2])]));
    let authority = runtime.database_login_authority();
    let read = StandaloneRead::begin(&runtime, &authority, ReadPolicy::WriterOnly).unwrap();
    let (stream, first) = read
        .stream(orders(&runtime, &[]), 1, ReadPurpose::Typed)
        .unwrap();
    run(stream.page(&first)).unwrap();
    assert_eq!(recorder.transcript(), FIRST_PAGE);
    drop(stream);
    assert_eq!(recorder.transcript()[9..], ["streamFinished 1 closedEarly"]);
}
