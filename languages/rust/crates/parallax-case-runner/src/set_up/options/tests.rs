use std::fs;
use std::time::Duration;

use parallax::{AdaptiveBackoff, Concurrency, IsolationLevel, RetryPolicy};
use parallax_core::AccessMode;

use super::{Options, optimistic_retries};
use crate::case::Case;

/// The options of a case whose `given` and `when` are `given` and `when`.
fn options(name: &str, given: &str, when: &str) -> Result<Options, String> {
    let root = std::env::temp_dir()
        .join(format!(
            "parallax-conformance-options-{}",
            std::process::id()
        ))
        .join(name);
    let cases = root.join("core/compatibility/cases");
    fs::create_dir_all(&cases).unwrap();
    let path = cases.join("case.yaml");
    fs::write(
        &path,
        format!("shape: read\ngiven: {given}\nwhen: {when}\n"),
    )
    .unwrap();
    Options::of(&Case::read(&root.canonicalize().unwrap(), &path).unwrap())
}

#[test]
fn a_transaction_resolves_what_its_unit_of_work_requests_over_the_root() {
    let options = options(
        "resolved",
        "{ databaseOptions: { isolation: serializable, concurrency: locking } }",
        "{ uow: { concurrency: optimistic } }",
    )
    .unwrap();

    let resolved = options.resolved();
    assert_eq!(
        (resolved.isolation(), resolved.concurrency_preference()),
        (IsolationLevel::Serializable, Concurrency::Optimistic)
    );
    assert_eq!(options.transaction(), Some(AccessMode::ReadWrite));
}

#[test]
fn a_retry_policy_takes_the_built_in_value_of_each_field_it_omits() {
    let options = options(
        "retry",
        "{ databaseOptions: { retry: { maxRetries: 3, retryDeadlocks: false } } }",
        "{ uow: { retry: { backoff: { baseDelay: 0.5 } } } }",
    )
    .unwrap();

    let built_in = RetryPolicy::default();
    assert_eq!(
        options.resolved().retry_policy(),
        RetryPolicy::new(built_in.max_retries()).with_backoff(
            AdaptiveBackoff::new(Duration::from_millis(500), built_in.backoff().max_delay())
                .unwrap()
        )
    );
}

#[test]
fn only_the_optimistic_switch_limits_optimistic_replays_within_the_bound() {
    let root = "{ databaseOptions: { retry: { maxRetries: 2, retryOptimisticConflicts: false, \
                  retryExclusionConflicts: false } } }";
    let inherited = options("inherited", root, "{ uow: {} }")
        .unwrap()
        .resolved()
        .retry_policy();
    assert_eq!(
        inherited,
        RetryPolicy::new(2)
            .with_retry_optimistic_conflicts(false)
            .with_retry_exclusion_conflicts(false)
    );
    assert_eq!(optimistic_retries(inherited), 0);

    let requested = options(
        "requested",
        root,
        "{ uow: { retry: { maxRetries: 3, retryDeadlocks: false, retryTemporalConflicts: false } } }",
    )
    .unwrap()
    .resolved()
    .retry_policy();
    assert_eq!(
        requested,
        RetryPolicy::new(3)
            .with_retry_deadlocks(false)
            .with_retry_temporal_conflicts(false)
    );
    assert_eq!(optimistic_retries(requested), 3);
}

#[test]
fn a_read_is_transactional_only_where_its_case_authors_a_unit_of_work() {
    let standalone = options("standalone", "{}", "{}").unwrap();
    let read_only = options("read-only", "{}", "{ uow: { accessMode: read-only } }").unwrap();

    assert_eq!(standalone.transaction(), None);
    assert_eq!(standalone.resolved(), parallax::TxnOptions::default());
    assert_eq!(read_only.transaction(), Some(AccessMode::ReadOnly));
}

#[test]
fn an_option_no_vocabulary_spells_is_refused() {
    let refused = [
        ("isolation", "{ uow: { isolation: snapshot } }"),
        ("preference", "{ uow: { concurrency: pessimistic } }"),
        ("access", "{ uow: { accessMode: write-only } }"),
        ("switch", "{ uow: { retry: { retryDeadlocks: 1 } } }"),
        ("bound", "{ uow: { retry: { maxRetries: -1 } } }"),
        (
            "backoff",
            "{ uow: { retry: { backoff: { baseDelay: 2, maxDelay: 1 } } } }",
        ),
    ];

    for (name, when) in refused {
        assert!(options(name, "{}", when).is_err(), "{name}");
    }
}

#[test]
fn a_member_no_option_is_read_from_is_refused_by_name() {
    let refused = [
        ("root", "{ databaseOptions: { novel: 1 } }", "{}"),
        (
            "root policy",
            "{ databaseOptions: { retry: { novel: 1 } } }",
            "{}",
        ),
        ("invocation", "{}", "{ uow: { novel: 1 } }"),
        (
            "invocation backoff",
            "{}",
            "{ uow: { retry: { backoff: { novel: 1 } } } }",
        ),
        (
            "actor",
            "{}",
            "{ actorIdentity: { kind: database-login, novel: 1 } }",
        ),
    ];
    for (name, given, when) in refused {
        let refusal = options(name, given, when).unwrap_err();
        assert!(refusal.contains("states novel"), "{name}: {refusal}");
    }
}

#[test]
fn a_delay_finer_than_a_policy_holds_is_refused() {
    let delayed = |name, delay| {
        let when = format!("{{ uow: {{ retry: {{ backoff: {{ baseDelay: {delay} }} }} }} }}");
        options(name, "{}", &when)
    };
    delayed("held", "0.008000001").unwrap();
    let refusal = delayed("finer", "0.0080000001").unwrap_err();
    assert!(refusal.contains("baseDelay"), "{refusal}");
}

#[test]
fn a_read_only_invocation_naming_a_concurrency_preference_is_refused() {
    let when = "{ uow: { accessMode: read-only, concurrency: optimistic } }";
    let refusal = options("read-only preference", "{}", when).unwrap_err();
    assert!(refusal.contains("concurrency preference"), "{refusal}");
}
