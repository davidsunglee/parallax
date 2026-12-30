//! Automatic Retry: the bounded loop that runs a transaction's attempt again
//! after a recoverable conflict, and the policy that bounds and paces it.

use std::future::Future;
use std::hash::{BuildHasher, RandomState};
use std::time::{Duration, Instant};

use crate::db_error::DatabaseErrorKind;
use crate::error::{Error, ErrorKind};
use crate::unit_work::{OPTIMISTIC_LOCK_CONFLICT, TEMPORAL_CONFLICT};

/// The window each wait between attempts is drawn from: a base delay that
/// doubles with each attempt, and grows with how long the failed attempt
/// took, up to a maximum. A draw may land anywhere down to zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AdaptiveBackoff {
    base_delay: Duration,
    max_delay: Duration,
}

impl Default for AdaptiveBackoff {
    /// Core's built-in backoff: 8 ms, at most 1 s.
    fn default() -> Self {
        Self::BUILT_IN
    }
}

impl AdaptiveBackoff {
    const BUILT_IN: Self = Self {
        base_delay: Duration::from_millis(8),
        max_delay: Duration::from_secs(1),
    };

    /// # Errors
    ///
    /// A [`ErrorKind::Usage`] error for a zero delay or a `base_delay` above
    /// `max_delay`.
    pub fn new(base_delay: Duration, max_delay: Duration) -> Result<Self, Error> {
        let refused = |why| Err(Error::new(ErrorKind::Usage, "retry-policy-invalid", why));
        if base_delay.is_zero() || max_delay.is_zero() {
            refused("each delay of a backoff is positive")
        } else if base_delay > max_delay {
            refused("a backoff's base delay does not exceed its max delay")
        } else {
            Ok(Self {
                base_delay,
                max_delay,
            })
        }
    }

    #[must_use]
    pub const fn base_delay(&self) -> Duration {
        self.base_delay
    }

    #[must_use]
    pub const fn max_delay(&self) -> Duration {
        self.max_delay
    }

    /// Core's window after attempt `attempt`, the first being 1, which took
    /// `took`.
    pub(crate) fn window(&self, attempt: u64, took: Duration) -> Duration {
        let doublings = attempt.saturating_sub(1);
        let mut fixed = self.base_delay;
        for _ in 0..doublings {
            if fixed >= self.max_delay {
                break;
            }
            fixed = fixed.saturating_mul(2);
        }
        // The duration's scale, a quarter doubled per attempt up to eight.
        let scaled = took.saturating_mul(1 << doublings.min(5)) / 4;
        fixed.max(scaled).min(self.max_delay)
    }
}

/// A uniform draw from `[0, window]`, a window too long to count in
/// nanoseconds drawn from as the longest that can.
#[expect(
    clippy::disallowed_methods,
    reason = "a reading that varies the draw and measures nothing"
)]
pub(crate) fn draw(window: Duration) -> Duration {
    let span = u128::from(u64::try_from(window.as_nanos()).unwrap_or(u64::MAX)) + 1;
    let random = u128::from(RandomState::new().hash_one(Instant::now()));
    Duration::from_nanos(u64::try_from((random * span) >> 64).unwrap_or(u64::MAX))
}

/// Which conflicts may replay a transaction's closure, how many times it may
/// run again, and how long it waits before each run.
#[expect(
    clippy::struct_excessive_bools,
    reason = "the four conflict categories are independently selectable"
)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RetryPolicy {
    max_retries: u32,
    backoff: AdaptiveBackoff,
    retry_deadlocks: bool,
    retry_optimistic_conflicts: bool,
    retry_temporal_conflicts: bool,
    retry_exclusion_conflicts: bool,
}

impl Default for RetryPolicy {
    /// Core's built-in policy: 10 retries with the built-in backoff.
    fn default() -> Self {
        Self::new(10)
    }
}

impl RetryPolicy {
    /// Enables all conflict categories with the built-in backoff and up to
    /// `max_retries` runs after the first. Zero runs the closure once.
    #[must_use]
    pub const fn new(max_retries: u32) -> Self {
        Self {
            max_retries,
            backoff: AdaptiveBackoff::BUILT_IN,
            retry_deadlocks: true,
            retry_optimistic_conflicts: true,
            retry_temporal_conflicts: true,
            retry_exclusion_conflicts: true,
        }
    }

    #[must_use]
    pub const fn with_backoff(self, backoff: AdaptiveBackoff) -> Self {
        Self { backoff, ..self }
    }

    /// Controls both deadlocks and serialization failures.
    #[must_use]
    pub const fn with_retry_deadlocks(self, enabled: bool) -> Self {
        Self {
            retry_deadlocks: enabled,
            ..self
        }
    }

    #[must_use]
    pub const fn with_retry_optimistic_conflicts(self, enabled: bool) -> Self {
        Self {
            retry_optimistic_conflicts: enabled,
            ..self
        }
    }

    #[must_use]
    pub const fn with_retry_temporal_conflicts(self, enabled: bool) -> Self {
        Self {
            retry_temporal_conflicts: enabled,
            ..self
        }
    }

    #[must_use]
    pub const fn with_retry_exclusion_conflicts(self, enabled: bool) -> Self {
        Self {
            retry_exclusion_conflicts: enabled,
            ..self
        }
    }

    #[must_use]
    pub const fn max_retries(&self) -> u32 {
        self.max_retries
    }

    #[must_use]
    pub const fn backoff(&self) -> AdaptiveBackoff {
        self.backoff
    }
    #[must_use]
    pub const fn retry_deadlocks(&self) -> bool {
        self.retry_deadlocks
    }

    #[must_use]
    pub const fn retry_optimistic_conflicts(&self) -> bool {
        self.retry_optimistic_conflicts
    }

    #[must_use]
    pub const fn retry_temporal_conflicts(&self) -> bool {
        self.retry_temporal_conflicts
    }

    #[must_use]
    pub const fn retry_exclusion_conflicts(&self) -> bool {
        self.retry_exclusion_conflicts
    }

    pub(crate) fn retry_eligible(&self, failure: &Error) -> bool {
        let conflict = |code| failure.kind() == ErrorKind::Conflict && failure.code() == code;
        (self.retry_optimistic_conflicts && conflict(OPTIMISTIC_LOCK_CONFLICT))
            || (self.retry_temporal_conflicts && conflict(TEMPORAL_CONFLICT))
            || (self.retry_exclusion_conflicts && failure.is_temporal_overlap())
            || (self.retry_deadlocks
                && failure
                    .as_database_error()
                    .is_some_and(|database| database.kind() == Some(DatabaseErrorKind::Deadlock)))
    }
}

/// What one attempt came to.
pub(crate) enum Attempted<T, E> {
    /// What the invocation returns, as the attempt left it.
    Finished(Result<T, E>),
    /// A failure eligible to run again, once its attempt has rolled back and
    /// started its connection's release.
    RetryCandidate(Failure<E>),
}

/// An attempt's failure: the error its closure returned, or the failure that
/// ended the attempt when the closure returned none.
pub(crate) enum Failure<E> {
    Returned(E),
    Ended(Error),
}

impl<E: From<Error>> Failure<E> {
    pub(crate) fn into_error(self) -> E {
        match self {
            Self::Returned(error) => error,
            Self::Ended(failure) => failure.into(),
        }
    }

    /// The failure the invocation returns once `attempts` spent the bound
    /// `policy` sets. A failure of Parallax's own names the attempt count;
    /// the closure's own error is returned unchanged.
    fn exhausted(self, attempts: u64, policy: &RetryPolicy) -> E {
        match self {
            Self::Returned(error) => error,
            Self::Ended(failure) => failure
                .noting(&format!(
                    "bounded retry exhausted after {attempts} attempts (max_retries={})",
                    policy.max_retries
                ))
                .into(),
        }
    }
}

/// Runs `attempt` until it finishes, or until `policy`'s bound is spent,
/// awaiting `wait` for a draw from the backoff's window before each run
/// after the first.
#[expect(
    clippy::disallowed_methods,
    reason = "the backoff's window scales with how long an attempt took, observed or not"
)]
pub(crate) async fn run_with_retry<T, E: From<Error>, A, W>(
    policy: &RetryPolicy,
    wait: impl Fn(Duration) -> W,
    attempt: impl Fn() -> A,
) -> Result<T, E>
where
    A: Future<Output = Attempted<T, E>>,
    W: Future<Output = ()>,
{
    let mut attempts: u64 = 0;
    loop {
        attempts += 1;
        let started = Instant::now();
        let failure = match attempt().await {
            Attempted::Finished(finished) => return finished,
            Attempted::RetryCandidate(failure) => failure,
        };
        if attempts > u64::from(policy.max_retries) {
            return Err(failure.exhausted(attempts, policy));
        }
        wait(draw(policy.backoff.window(attempts, started.elapsed()))).await;
    }
}

#[cfg(test)]
mod tests;
