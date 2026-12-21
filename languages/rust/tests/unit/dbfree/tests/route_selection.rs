//! The walk from a read policy to the routes it tries, against a scripted
//! adapter: the failures that move an acquisition, and the disposal no real
//! server leaves unconfirmed.

use std::cell::{Cell, RefCell};
use std::future::{Future, ready};
use std::pin::pin;
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use parallax_core::{
    AcquisitionError, AcquisitionReason, DatabaseError, Dialect, FailedAcquisition, FallbackReason,
    Invalidation, NativeFailure, PortError, ReadPolicy, ReleaseOutcome, Route, RouteFailure,
    RouteSelection, RouteStep, acquire_routed,
};

const BUDGET: Duration = Duration::from_secs(10);

const DISPOSED: ReleaseOutcome = ReleaseOutcome::Invalidated(Invalidation::Closed);

/// A route that gave no connection, for `reason`.
fn refused(reason: AcquisitionReason) -> RouteFailure {
    AcquisitionError::new(reason, None).into()
}

/// A route whose connection was lost as it was set up, and released as
/// `release` says.
fn lost(lost_unused: bool, release: ReleaseOutcome) -> RouteFailure {
    RouteFailure {
        release: Some(release),
        lost_unused,
        ..refused(AcquisitionReason::Unavailable)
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
        release: Some(ReleaseOutcome::Returned),
        lost_unused: false,
    }
}

/// How an acquisition under `policy` ends whose first route fails with
/// `first` and whose next, where it tries one, is starved, and every step it
/// tried.
fn walked(policy: ReadPolicy, first: RouteFailure) -> (FailedAcquisition, Vec<RouteStep>) {
    let steps = RefCell::new(Vec::new());
    let first = Cell::new(Some(first));
    let ended = {
        let acquiring = pin!(acquire_routed(policy, BUDGET, |step| {
            steps.borrow_mut().push(step);
            let failure = first
                .take()
                .unwrap_or_else(|| refused(AcquisitionReason::Timeout));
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
        let (_, steps) = walked(policy, refused(AcquisitionReason::Unavailable));
        assert_eq!(steps, expected, "{policy:?}");
    }
}

#[test]
fn only_an_unavailable_reader_or_one_lost_unused_moves_a_preferred_acquisition() {
    let moves = [
        (
            refused(AcquisitionReason::Unavailable),
            FallbackReason::Unavailable,
            None,
        ),
        (
            lost(true, DISPOSED),
            FallbackReason::ConnectionLost,
            Some(DISPOSED),
        ),
    ];
    for (first, reason, release) in moves {
        let (ended, _) = walked(ReadPolicy::ReaderPreferred, first);
        let selection = RouteSelection {
            route: Route::Writer,
            fallback: Some(reason),
        };
        assert_eq!(
            (ended.selection, ended.failure.release),
            (selection, release)
        );
    }

    let refusals = [
        AcquisitionReason::Timeout,
        AcquisitionReason::QueueRejected,
        AcquisitionReason::Closed,
        AcquisitionReason::PreparationFailed,
        AcquisitionReason::AuthorizationFailed,
        AcquisitionReason::AuthenticationRefused,
        AcquisitionReason::CredentialsRefused,
    ]
    .map(refused);
    let kept = [
        lost(false, DISPOSED),
        lost(true, ReleaseOutcome::ReleaseUnconfirmed),
        refused_statement(),
    ];
    for first in refusals.into_iter().chain(kept) {
        let (ended, steps) = walked(ReadPolicy::ReaderPreferred, first.clone());
        let selection = RouteSelection {
            route: Route::Reader,
            fallback: None,
        };
        assert_eq!(
            (ended.selection, ended.failure.release, steps.len()),
            (selection, first.release, 1),
            "{first:?}"
        );
    }
}
