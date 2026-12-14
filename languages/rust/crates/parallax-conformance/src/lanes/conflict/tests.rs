use parallax::RetryPolicy;

use super::admit_attempts;

#[test]
fn a_shortfall_can_end_the_case_only_when_the_policy_cannot_replay_it() {
    let policy = RetryPolicy::new(2);
    assert!(admit_attempts(policy, 1, false).is_ok());
    assert!(admit_attempts(policy, 1, true).is_err());
    assert!(admit_attempts(policy, 3, true).is_ok());
    assert!(admit_attempts(policy, 4, false).is_err());

    let disabled = policy.with_retry_optimistic_conflicts(false);
    assert!(admit_attempts(disabled, 1, true).is_ok());
    assert!(admit_attempts(disabled, 2, false).is_err());
}
