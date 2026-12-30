//! The walk from a read policy to the routes it tries, against a scripted
//! adapter: the failures that move an acquisition, and the disposal no real
//! server leaves unconfirmed.

use std::cell::{Cell, RefCell};
use std::future::{Future, pending, ready};
use std::pin::pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use parallax_core::{
    CleanupCode, CleanupIssue, CleanupOccasion, ConnectionAcquisitionError,
    ConnectionAcquisitionReason, ConnectionReleaseDisposition, ConnectionReleaseOutcome,
    DatabaseError, Dialect, FallbackReason, NativeFailure, PortError, ReadPolicy, ResourceReport,
    ResourceReportSink, Route, RouteFailure, RouteSelection, RouteStep, RoutedConnectionFailure,
    acquire_routed,
};

const BUDGET: Duration = Duration::from_secs(10);

fn disposed(code: CleanupCode) -> ConnectionReleaseOutcome {
    ConnectionReleaseOutcome::invalidated(code.into())
}

/// A route that gave no connection, for `reason`.
fn refused(reason: ConnectionAcquisitionReason) -> RouteFailure {
    ConnectionAcquisitionError::new(reason, None).into()
}

/// A route whose connection was lost as it was set up, and released as
/// `release` says.
fn lost(lost_unused: bool, release: ConnectionReleaseOutcome) -> RouteFailure {
    RouteFailure {
        release: Some(release),
        lost_unused,
        ..refused(ConnectionAcquisitionReason::Unavailable)
    }
}

/// A route whose server refused a statement of the set-up.
fn refused_statement() -> RouteFailure {
    let refusal = NativeFailure {
        code: Some("0A000"),
        message: "scripted",
        constraint: None,
        schema: None,
        table: None,
    };
    RouteFailure {
        error: PortError::Database(DatabaseError::classify(&Dialect::POSTGRES, refusal)),
        release: Some(ConnectionReleaseOutcome::returned()),
        lost_unused: false,
    }
}

fn disposition(failure: &RouteFailure) -> Option<ConnectionReleaseDisposition> {
    failure
        .release
        .as_ref()
        .map(ConnectionReleaseOutcome::disposition)
}

/// How an acquisition under `policy` ends whose first route fails with
/// `first` and whose next, where it tries one, is starved, and every step it
/// tried.
fn walked(policy: ReadPolicy, first: RouteFailure) -> (RoutedConnectionFailure, Vec<RouteStep>) {
    let steps = RefCell::new(Vec::new());
    let first = Cell::new(Some(first));
    let nowhere = ResourceReportSink::inert();
    let ended = {
        let acquiring = pin!(acquire_routed(policy, BUDGET, &nowhere, |step| {
            steps.borrow_mut().push(step);
            let failure = first
                .take()
                .unwrap_or_else(|| refused(ConnectionAcquisitionReason::Timeout));
            ready(Err(failure))
        }));
        match acquiring.poll(&mut Context::from_waker(Waker::noop())) {
            Poll::Ready(ended) => ended.err().unwrap(),
            Poll::Pending => unreachable!("every scripted route answers at once"),
        }
    };
    (ended, steps.into_inner())
}

#[test]
fn a_policy_gives_each_route_it_tries_its_share_of_one_budget() {
    let alone = |route| RouteStep {
        route,
        within: BUDGET,
        may_fall_back: false,
    };
    let preferred = RouteStep {
        route: Route::Reader,
        within: BUDGET / 2,
        may_fall_back: true,
    };
    for (policy, expected) in [
        (ReadPolicy::WriterOnly, vec![alone(Route::Writer)]),
        (ReadPolicy::ReaderOnly, vec![alone(Route::Reader)]),
        (
            ReadPolicy::ReaderPreferred,
            vec![preferred, alone(Route::Writer)],
        ),
    ] {
        let (_, steps) = walked(policy, refused(ConnectionAcquisitionReason::Unavailable));
        assert_eq!(steps, expected, "{policy:?}");
    }
}

#[test]
fn only_an_unavailable_reader_or_one_lost_unused_moves_a_preferred_acquisition() {
    let moves = [
        (
            refused(ConnectionAcquisitionReason::Unavailable),
            FallbackReason::Unavailable,
            None,
        ),
        (
            lost(true, disposed(CleanupCode::StateUnreadable)),
            FallbackReason::ConnectionLost,
            Some(ConnectionReleaseDisposition::Invalidated),
        ),
    ];
    for (first, reason, release) in moves {
        let (ended, _) = walked(ReadPolicy::ReaderPreferred, first);
        let selection = RouteSelection {
            route: Route::Writer,
            fallback: Some(reason),
        };
        assert_eq!(
            (ended.selection, disposition(&ended.failure)),
            (selection, release)
        );
    }

    let refusals = [
        ConnectionAcquisitionReason::Timeout,
        ConnectionAcquisitionReason::QueueRejected,
        ConnectionAcquisitionReason::Closed,
        ConnectionAcquisitionReason::PreparationFailed,
        ConnectionAcquisitionReason::AuthorizationFailed,
        ConnectionAcquisitionReason::AuthenticationRefused,
        ConnectionAcquisitionReason::CredentialsRefused,
    ]
    .map(refused);
    let kept = [
        lost(false, disposed(CleanupCode::StateUnreadable)),
        lost(
            true,
            ConnectionReleaseOutcome::unconfirmed(CleanupCode::HandoffFailed.into()),
        ),
        refused_statement(),
    ];
    for first in refusals.into_iter().chain(kept) {
        let (ended, steps) = walked(ReadPolicy::ReaderPreferred, first.clone());
        let selection = RouteSelection {
            route: Route::Reader,
            fallback: None,
        };
        assert_eq!(
            (ended.selection, disposition(&ended.failure), steps.len()),
            (selection, disposition(&first), 1),
            "{first:?}"
        );
    }
}

/// What a preferred acquisition left on its failure, where it failed, and what
/// it reported: its reader was lost unused, and its writer then failed with
/// `last`, or never answered and was dropped unanswered.
fn left_the_reader(last: Option<RouteFailure>) -> (Option<Vec<CleanupCode>>, Vec<CleanupCode>) {
    let reports = Arc::new(Mutex::new(Vec::new()));
    let sink = {
        let reports = Arc::clone(&reports);
        ResourceReportSink::new(move |report| {
            let ResourceReport::Cleanup { occasion, code } = *report else {
                panic!("a selection proves no route, so not {report}");
            };
            assert_eq!(occasion, CleanupOccasion::Operation);
            reports.lock().unwrap().push(code);
        })
    };
    let last = Cell::new(last);
    let ended = {
        let acquiring = pin!(acquire_routed(
            ReadPolicy::ReaderPreferred,
            BUDGET,
            &sink,
            async |step: RouteStep| match step.route {
                Route::Reader => Err(lost(true, disposed(CleanupCode::StateUnreadable))),
                Route::Writer => match last.take() {
                    Some(failure) => Err(failure),
                    None => pending().await,
                },
            }
        ));
        match acquiring.poll(&mut Context::from_waker(Waker::noop())) {
            Poll::Ready(ended) => ended.err(),
            Poll::Pending => None,
        }
    };
    let kept = ended.and_then(|failed| failed.failure.release);
    let kept = kept.map(|release| release.issues().iter().map(CleanupIssue::code).collect());
    let reported = reports.lock().unwrap().clone();
    (kept, reported)
}

#[test]
fn a_reader_left_behind_reports_its_release_unless_the_failure_carries_it() {
    let reader_s = || vec![CleanupCode::StateUnreadable];
    let of_its_own = lost(false, disposed(CleanupCode::Suspect));
    assert_eq!(
        [
            left_the_reader(Some(of_its_own)),
            left_the_reader(Some(refused(ConnectionAcquisitionReason::Timeout))),
            left_the_reader(None),
        ],
        [
            (Some(vec![CleanupCode::Suspect]), reader_s()),
            (Some(reader_s()), vec![]),
            (None, reader_s()),
        ]
    );
}
