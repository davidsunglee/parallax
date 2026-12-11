use std::time::Duration;

use parallax::{AdaptiveBackoff, ErrorKind, RetryPolicy};

const MS: Duration = Duration::from_millis(1);

#[test]
fn a_backoff_with_a_zero_delay_or_a_base_above_its_max_cannot_be_built() {
    for (base, max) in [(Duration::ZERO, MS), (MS, Duration::ZERO), (2 * MS, MS)] {
        let refused = AdaptiveBackoff::new(base, max).unwrap_err();
        assert_eq!(
            (refused.kind(), refused.code()),
            (ErrorKind::Usage, "retry-policy-invalid")
        );
    }
    let equal = AdaptiveBackoff::new(MS, MS).unwrap();
    assert_eq!((equal.base_delay(), equal.max_delay()), (MS, MS));
}

#[test]
fn the_built_in_policy_is_core_s() {
    let policy = RetryPolicy::default();
    assert_eq!(policy.max_retries(), 10);
    assert_eq!(policy.backoff(), AdaptiveBackoff::default());
    assert_eq!(
        (policy.backoff().base_delay(), policy.backoff().max_delay()),
        (8 * MS, Duration::from_secs(1))
    );
    let custom = AdaptiveBackoff::new(MS, 2 * MS).unwrap();
    assert_eq!(RetryPolicy::new(3).with_backoff(custom).backoff(), custom);
}
