//! What a standalone stream tells its handlers where a page of it fails, is
//! dropped, or waits for its connection's release.

mod observed_reads;
mod scripted_port;

use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Waker};

use observed_reads::{page_of, runtime, stream_orders};
use parallax_core::{
    AcquisitionError, AcquisitionReason, CellError, CleanupCode, CleanupOccasion, NeutralType,
    PortError, ReleaseDisposition, ReleaseOutcome, ResourceReport, Runtime,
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
fn a_failed_statement_fails_its_page_and_that_the_stream() {
    let port = ScriptedPort::answering([page_of(&[1, 2]), Answer::Proceed, unreadable()]);
    let (recorder, runtime) = observed(&port);
    let failure = run(stream_orders(&runtime, 1)).unwrap_err();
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
    run(stream_orders(&runtime, 1)).unwrap_err();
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
        acquisition.cleanup(),
        Some((ReleaseDisposition::Invalidated, &[CleanupCode::Suspect][..]))
    );
    assert_eq!(recorder.resource_reports(), []);
}

/// What a stream dropped after `polls` told its handler from the start of its
/// first page's `skipped` event on.
fn abandoned(
    port: &ScriptedPort,
    polls: usize,
    skipped: usize,
) -> (Vec<String>, LifecycleRecorder) {
    let (recorder, runtime) = observed(port);
    dropped_after(polls, stream_orders(&runtime, 1));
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
        Some("preparation-failed")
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
        recorder.events()[7].cleanup(),
        Some((
            ReleaseDisposition::Unconfirmed,
            &[CleanupCode::NotAwaited][..]
        ))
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
    let (settled, streamed) = run_woken(scripted_port::both(settling, stream_orders(&runtime, 1)));
    assert_eq!((settled, streamed.is_ok()), ((), true));
    assert_eq!(
        recorder.transcript().last().unwrap(),
        "streamFinished 1 exhausted"
    );
}
