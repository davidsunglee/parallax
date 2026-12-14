use std::cell::RefCell;
use std::collections::VecDeque;
use std::pin::pin;
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use super::{AdaptiveBackoff, Attempted, Failure, RetryPolicy, draw, run_with_retry};
use crate::db_error::{DatabaseError, NativeFailure};
use crate::dialect::Dialect;
use crate::error::{Error, ErrorKind};
use crate::port::PortError;
use crate::unit_work::OPTIMISTIC_LOCK_CONFLICT;

const MS: Duration = Duration::from_millis(1);

/// The output of `future`, which completes at its first poll.
fn ready<F: Future>(future: F) -> F::Output {
    match pin!(future).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(output) => output,
        Poll::Pending => unreachable!("nothing the loop awaits here is pending"),
    }
}

fn database_failure(sqlstate: &str) -> Error {
    PortError::Database(DatabaseError::classify(
        &Dialect::POSTGRES,
        NativeFailure {
            code: Some(sqlstate),
            message: "refused",
            constraint: None,
            schema: None,
            table: None,
        },
    ))
    .into()
}

fn conflict() -> Error {
    Error::new(ErrorKind::Conflict, OPTIMISTIC_LOCK_CONFLICT, "a row moved")
}

#[test]
fn the_window_doubles_from_the_base_delay_up_to_the_max() {
    let backoff = AdaptiveBackoff::default();
    let windows: Vec<Duration> = (1..=9)
        .map(|attempt| backoff.window(attempt, Duration::ZERO))
        .collect();
    assert_eq!(
        windows,
        [8, 16, 32, 64, 128, 256, 512, 1000, 1000].map(|ms| ms * MS)
    );
    assert_eq!(
        backoff.window(u64::MAX, Duration::ZERO),
        Duration::from_secs(1)
    );
}

#[test]
fn the_window_doubles_past_a_factor_too_large_for_u32_until_the_max() {
    let backoff = AdaptiveBackoff::new(Duration::from_nanos(1), Duration::from_secs(10)).unwrap();
    let windows: Vec<Duration> = (33..=35)
        .map(|attempt| backoff.window(attempt, Duration::ZERO))
        .collect();
    assert_eq!(
        windows,
        [
            Duration::from_nanos(1 << 32),
            Duration::from_nanos(1 << 33),
            Duration::from_secs(10)
        ]
    );
}

#[test]
fn the_window_grows_with_the_failed_attempt_s_duration_up_to_eight_times_it() {
    let backoff = AdaptiveBackoff::new(MS, Duration::from_secs(60)).unwrap();
    let took = 100 * MS;
    let windows: Vec<Duration> = (1..=7)
        .map(|attempt| backoff.window(attempt, took))
        .collect();
    assert_eq!(windows, [25, 50, 100, 200, 400, 800, 800].map(|ms| ms * MS));
    assert_eq!(backoff.window(3, Duration::MAX), Duration::from_secs(60));
}

#[test]
fn a_draw_lands_within_its_window() {
    let window = 10 * MS;
    let draws: Vec<Duration> = (0..256).map(|_| draw(window)).collect();
    assert!(draws.iter().all(|&drawn| drawn <= window));
    assert!(draws.iter().any(|&drawn| drawn != draws[0]));
    assert_eq!(draw(Duration::ZERO), Duration::ZERO);
    assert!(draw(Duration::MAX) <= Duration::MAX);
}

#[test]
fn only_a_deadlock_category_failure_or_an_optimistic_lock_conflict_is_recoverable() {
    let policy = RetryPolicy::default();
    assert!(policy.retry_eligible(&database_failure("40P01")));
    assert!(policy.retry_eligible(&database_failure("40001")));
    assert!(policy.retry_eligible(&conflict()));
    for refused in [
        database_failure("55P03"),
        database_failure("23505"),
        database_failure("42P01"),
        Error::new(ErrorKind::Conflict, "missing-target", "gone"),
        Error::new(ErrorKind::Usage, OPTIMISTIC_LOCK_CONFLICT, "not a conflict"),
        Error::new(ErrorKind::Usage, "attempt-rollback-only", "abandoned"),
    ] {
        assert!(!policy.retry_eligible(&refused), "{refused:?}");
    }
}

#[test]
fn eligibility_depends_on_the_category_independently_of_the_bound() {
    let optimistic = RetryPolicy::new(0).with_retry_deadlocks(false);
    let deadlocks = RetryPolicy::new(0).with_retry_optimistic_conflicts(false);
    for code in ["40P01", "40001"] {
        let failure = database_failure(code);
        assert!(!optimistic.retry_eligible(&failure));
        assert!(deadlocks.retry_eligible(&failure));
    }
    assert!(optimistic.retry_eligible(&conflict()));
    assert!(!deadlocks.retry_eligible(&conflict()));
}

/// What a scripted loop did: each attempt's position among the attempts,
/// and each wait it was asked for.
#[derive(Default)]
struct Ran {
    attempts: usize,
    waits: Vec<Duration>,
}

/// Runs the loop under `policy` over attempts answering `script` in turn.
fn scripted(
    policy: &RetryPolicy,
    script: Vec<Attempted<&'static str, Error>>,
) -> (Result<&'static str, Error>, Ran) {
    let script = RefCell::new(VecDeque::from(script));
    let ran = RefCell::new(Ran::default());
    let outcome = ready(run_with_retry(
        policy,
        |delay| {
            ran.borrow_mut().waits.push(delay);
            async {}
        },
        || {
            ran.borrow_mut().attempts += 1;
            let next = script.borrow_mut().pop_front().unwrap();
            async move { next }
        },
    ));
    (outcome, ran.into_inner())
}

fn candidate() -> Attempted<&'static str, Error> {
    Attempted::RetryCandidate(Failure::Ended(conflict()))
}

#[test]
fn a_candidate_runs_again_after_a_wait_until_an_attempt_finishes() {
    let (outcome, ran) = scripted(
        &RetryPolicy::default(),
        vec![candidate(), candidate(), Attempted::Finished(Ok("done"))],
    );
    assert_eq!(outcome.unwrap(), "done");
    assert_eq!(ran.attempts, 3);
    assert_eq!(ran.waits.len(), 2);
    assert!(ran.waits.iter().all(|&wait| wait <= Duration::from_secs(1)));
}

#[test]
fn a_finished_attempt_returns_at_once_whatever_it_returned() {
    let declined = Error::new(ErrorKind::Usage, "declined", "no");
    let (outcome, ran) = scripted(
        &RetryPolicy::default(),
        vec![Attempted::Finished(Err(declined))],
    );
    assert_eq!(outcome.unwrap_err().code(), "declined");
    assert_eq!((ran.attempts, ran.waits.len()), (1, 0));
}

#[test]
fn a_spent_bound_returns_the_last_failure_noting_the_attempts_without_a_last_wait() {
    let (outcome, ran) = scripted(
        &RetryPolicy::new(2),
        vec![candidate(), candidate(), candidate()],
    );
    let failure = outcome.unwrap_err();
    assert_eq!(failure.code(), OPTIMISTIC_LOCK_CONFLICT);
    assert!(
        failure
            .to_string()
            .ends_with("; bounded retry exhausted after 3 attempts (max_retries=2)"),
        "{failure}"
    );
    assert_eq!((ran.attempts, ran.waits.len()), (3, 2));
}

#[test]
fn a_bound_of_zero_runs_once_and_never_waits() {
    let (outcome, ran) = scripted(&RetryPolicy::new(0), vec![candidate()]);
    assert_eq!(outcome.unwrap_err().code(), OPTIMISTIC_LOCK_CONFLICT);
    assert_eq!((ran.attempts, ran.waits.len()), (1, 0));
}

#[test]
fn a_spent_bound_returns_the_closure_s_own_error_unchanged() {
    let returned = Error::new(ErrorKind::Usage, "declined", "the closure's own");
    let (outcome, _) = scripted(
        &RetryPolicy::new(0),
        vec![Attempted::RetryCandidate(Failure::Returned(returned))],
    );
    assert_eq!(
        outcome.unwrap_err().to_string(),
        "[declined] the closure's own"
    );
}
