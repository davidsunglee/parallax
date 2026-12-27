use std::path::Path;

use parallax::RetryPolicy;

use super::{admit_attempts, attempts};
use crate::case::Case;
use crate::perform::drive;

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

#[test]
fn an_attempt_affects_the_whole_number_of_rows_it_states() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../..")
        .canonicalize()
        .unwrap();
    let affecting = |rows: &str| {
        let text = format!(
            "model: models/account.yaml
shape: conflict
when: {{attempts: [{{write: {{id: 1, observedVersion: 1}}, affectedRows: {rows}}}]}}"
        );
        let case = Case::decode(&root, "case.yaml".to_owned(), &text).unwrap();
        drive(async {
            let set_up = case.set_up_offline().await?;
            let target = set_up.model.entities().next().unwrap();
            let attempts = attempts(&set_up, target)?;
            Ok(attempts.iter().map(|attempt| attempt.affected).collect())
        })
    };
    for rows in ["1", "1.0"] {
        assert_eq!(affecting(rows).unwrap(), [1_u64], "{rows}");
    }
    for no_count in ["1.5", "-1", "'1'"] {
        let affecting: Result<Vec<u64>, _> = affecting(no_count);
        assert!(affecting.is_err(), "{no_count}");
    }
}
