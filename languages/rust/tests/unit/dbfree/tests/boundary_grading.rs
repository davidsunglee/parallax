//! What grading holds a boundary's run to, where no live run goes wrong.

#[path = "../../../api/cases/altered.rs"]
mod altered;

use altered::{altered, once, without_lifecycle};
use parallax_case_runner::case::Case;
use parallax_case_runner::observations::Observations;
use parallax_yaml_json::parse_yaml;

/// What grading `case` finds of a run that observed `observed`, a YAML mapping.
fn found(case: &Case, observed: &str) -> Vec<String> {
    let observed = observed.replace('\n', "\n  ");
    let envelope = format!("emissions: []\nobservations:{observed}");
    let observed = Observations::read(&parse_yaml(&envelope).unwrap()).unwrap();
    match case.grade(&observed) {
        Ok(()) => Vec::new(),
        Err(found) => found.iter().map(str::to_owned).collect(),
    }
}

/// Holds each of `changes`, a run of the case `id` as `rewrite` leaves it that
/// observed `met` but for one respect, to the key it differs on.
fn differ_each(
    id: &str,
    rewrite: impl FnOnce(&str) -> String,
    met: &str,
    changes: &[(&str, &str, &str)],
) {
    let (boundary, _checkout) = altered(id, rewrite);
    boundary.resolve_oracle().unwrap();
    assert_eq!(found(&boundary, met), [""; 0]);
    for (key, stated, changed) in changes {
        let found = found(&boundary, &once(met, stated, changed));
        let [only] = &found[..] else {
            panic!("{key}: {changed}: {found:?}");
        };
        assert!(only.starts_with(key), "{key}: {changed}: {only}");
    }
}

/// The run of `m-unit-work-036`, which amends the row it read.
const COMMITTED: &str = "
outcome: committed
attempts: [{outcome: committed, databaseCalls: 2}]
databaseCalls: 2
runs: 1
reads: ['250.00']
keys: []
sessionDefault: read-uncommitted
removed: [{id: 2, owner: Linus, balance: '250.00', version: 1}]
added: [{id: 2, owner: Linus, balance: '251.00', version: 2}]";

/// The run of `m-unit-work-004`, which reads its own amendment and aborts.
const ABORTED: &str = "
outcome: aborted
attempts: [{outcome: rolledBack, databaseCalls: 3}]
databaseCalls: 3
runs: 1
reads: ['250.00', '251.00']
keys: []
removed: []
added: []";

#[test]
fn a_committed_boundary_is_held_to_one_attempt_and_its_one_amendment() {
    const ATTEMPT: &str = "{outcome: committed, databaseCalls: 2}";
    const CALLS: &str = "\ndatabaseCalls: 2\n";
    const ADDED: &str = "added: [{id: 2, owner: Linus, balance: '251.00', version: 2}]";
    const REMOVED: &str = "removed: [{id: 2, owner: Linus, balance: '250.00', version: 1}]\n";
    let stored = |changed| ("stored", ADDED, changed);
    differ_each(
        "m-unit-work-036",
        str::to_owned,
        COMMITTED,
        &[
            ("outcome", "outcome: committed\n", "outcome: aborted\n"),
            (
                "attempts",
                ATTEMPT,
                "{outcome: committed, databaseCalls: 2}, {outcome: committed, databaseCalls: 0}",
            ),
            ("databaseCalls", CALLS, "\ndatabaseCalls: 1\n"),
            ("databaseCalls", CALLS, "\ndatabaseCalls: 3\n"),
            ("databaseCalls", CALLS, "\n"),
            ("reads", "['250.00']", "['251.00']"),
            ("keys", "keys: []", "keys: [100]"),
            (
                "sessionDefault",
                "sessionDefault: read-uncommitted",
                "sessionDefault: read-committed",
            ),
            ("sessionDefault", "sessionDefault: read-uncommitted\n", ""),
            stored("added: []"),
            stored("added: null"),
            stored(""),
            stored("added: [{id: 2, owner: Linus, balance: '252.00', version: 2}]"),
            stored("added: [{id: 2, owner: Linus, balance: '251.00', version: 1}]"),
            stored("added: [{id: 2, owner: Ada, balance: '251.00', version: 2}]"),
            stored("added: [{id: 1, owner: Linus, balance: '251.00', version: 2}]"),
            stored(
                "added: [{id: 2, owner: Linus, balance: '251.00', version: 2}, \
                 {id: 1, owner: Ada, balance: '101.00', version: 2}]",
            ),
            ("stored", REMOVED, "removed: []\n"),
            ("stored", REMOVED, ""),
        ],
    );
}

/// The run of `m-execution-authority-001`, whose one read is its one call.
const READ_ONCE: &str = "
outcome: committed
attempts: [{outcome: committed, databaseCalls: 1}]
databaseCalls: 1
runs: 1
reads: ['250.00']
keys: []
removed: []
added: []";

#[test]
fn a_boundary_that_states_no_count_is_held_to_one_call() {
    differ_each(
        "m-execution-authority-001",
        |text| once(text, "  databaseCalls: 1\n", ""),
        READ_ONCE,
        &[
            ("databaseCalls", "\ndatabaseCalls: 1", "\ndatabaseCalls: 2"),
            ("databaseCalls", "\ndatabaseCalls: 1", "\ndatabaseCalls: 0"),
            (
                "attempts",
                "committed, databaseCalls: 1",
                "committed, databaseCalls: 2",
            ),
        ],
    );
}

#[test]
fn a_count_stated_as_an_integral_float_is_the_integer_it_is() {
    for (id, stated, float, met, observed, others) in [
        (
            "m-unit-work-004",
            "  databaseCalls: 3\n",
            "  databaseCalls: 3.0\n",
            ABORTED,
            "\ndatabaseCalls: 3\n",
            ["\ndatabaseCalls: 1\n", "\ndatabaseCalls: 3.0\n"],
        ),
        (
            "m-unit-work-036",
            "    postgres: 2\n",
            "    postgres: 2.0\n",
            COMMITTED,
            "\ndatabaseCalls: 2\n",
            ["\ndatabaseCalls: 1\n", "\ndatabaseCalls: 2.0\n"],
        ),
    ] {
        let changes = others.map(|other| ("databaseCalls", observed, other));
        differ_each(id, |text| once(text, stated, float), met, &changes);
    }
}

#[test]
fn a_count_that_states_none_on_postgres_is_found_and_not_defaulted() {
    for stated in [
        "{mariadb: 1}",
        "{}",
        "{postgres: null}",
        "{postgres: '1'}",
        "{postgres: -1}",
        "null",
        "true",
        "1.5",
    ] {
        let (boundary, _checkout) = altered("m-execution-authority-001", |text| {
            let changed = format!("  databaseCalls: {stated}\n");
            once(text, "  databaseCalls: 1\n", &changed)
        });
        boundary.resolve_oracle().unwrap();
        let found = found(&boundary, READ_ONCE);
        assert!(
            found[0].starts_with("boundary: databaseCalls states no count on postgres"),
            "{stated}: {found:?}"
        );
    }
}

#[test]
fn an_aborted_boundary_rolls_back_and_leaves_every_row_as_it_was() {
    differ_each(
        "m-unit-work-004",
        str::to_owned,
        ABORTED,
        &[
            ("outcome", "outcome: aborted", "outcome: committed"),
            ("attempts", "rolledBack", "rollbackFailed"),
            ("attempts", "rolledBack", "null"),
            ("databaseCalls", "\ndatabaseCalls: 3", "\ndatabaseCalls: 2"),
            ("reads", "['250.00', '251.00']", "['250.00', '250.00']"),
            (
                "stored",
                "removed: []",
                "removed: [{id: 2, balance: '250.00'}]",
            ),
            ("stored", "added: []", "added: [{id: 2, balance: '251.00'}]"),
            ("stored", "removed: []\nadded: []", ""),
        ],
    );
}

/// The run of `m-auto-retry-001`, whose first write a fault refuses once.
const REPLAYED: &str = "
outcome: committed
attempts: [{outcome: rolledBack, databaseCalls: 2}, {outcome: committed, databaseCalls: 2}]
databaseCalls: 4
runs: 2
reads: ['250.00', '250.00']
keys: []
removed: [{id: 2, owner: Linus, balance: '250.00', version: 1}]
added: [{id: 2, owner: Linus, balance: '251.00', version: 2}]";

#[test]
fn a_replayed_boundary_is_held_to_its_struck_attempt_and_one_amendment() {
    const STRUCK: &str = "{outcome: rolledBack, databaseCalls: 2}, ";
    differ_each(
        "m-auto-retry-001",
        str::to_owned,
        REPLAYED,
        &[
            ("outcome", "outcome: committed\n", "outcome: deadlock\n"),
            ("attempts", STRUCK, ""),
            ("attempts", STRUCK, &format!("{STRUCK}{STRUCK}")),
            (
                "attempts",
                STRUCK,
                "{outcome: rollbackFailed, databaseCalls: 2}, ",
            ),
            (
                "attempts",
                STRUCK,
                "{outcome: rolledBack, databaseCalls: 1}, ",
            ),
            ("databaseCalls", "\ndatabaseCalls: 4", "\ndatabaseCalls: 3"),
            ("runs", "runs: 2", "runs: 1"),
            ("reads", "['250.00', '250.00']", "['250.00', '251.00']"),
            ("reads", "['250.00', '250.00']", "['250.00']"),
            (
                "stored",
                "balance: '251.00', version: 2",
                "balance: '252.00', version: 3",
            ),
        ],
    );
}

/// `REPLAYED` and `ABORTED` are what a runtime that ignored the policy, or a run
/// that never committed, would leave.
#[test]
fn a_run_its_fault_and_policy_do_not_admit_is_found() {
    type Change = fn(&str) -> String;
    let ended = "no boundary Rust opens under the case's fault ends in";
    let changed: [(&str, Change, &str, String); 4] = [
        (
            "m-auto-retry-001",
            |text| once(text, "  uow:\n", "  uow:\n    retry: {maxRetries: 0}\n"),
            REPLAYED,
            format!("{ended} committed"),
        ),
        (
            "m-auto-retry-001",
            |text| {
                once(
                    text,
                    "fault: serialization-failure",
                    "fault: lock-wait-timeout",
                )
            },
            REPLAYED,
            format!("{ended} committed"),
        ),
        (
            "m-unit-work-004",
            |text| {
                let fault = "given:\n  fault: connection-cleanup-failure\nwhen:\n";
                once(text, "when:\n", fault)
            },
            ABORTED,
            format!("{ended} aborted"),
        ),
        (
            "m-execution-authority-001",
            |text| once(text, "when:\n", "given:\n  fault: deadlock\nwhen:\n"),
            READ_ONCE,
            "databaseCalls states 1, fewer than its struck attempts make".to_owned(),
        ),
    ];
    for (id, change, observed, ungraded) in changed {
        let (boundary, _checkout) = altered(id, change);
        boundary.resolve_oracle().unwrap();
        let found = found(&boundary, observed);
        assert_eq!(found[0], format!("boundary: {ungraded}"), "{id}");
    }
}

/// The run of `m-auto-retry-005`, whose every write a fault refuses.
const EXHAUSTED: &str = "
outcome: serialization-failure
attempts:
  - {outcome: rolledBack, databaseCalls: 2}
  - {outcome: rolledBack, databaseCalls: 2}
  - {outcome: rolledBack, databaseCalls: 2}
databaseCalls: 6
runs: 3
reads: ['250.00', '250.00', '250.00']
keys: []
removed: []
added: []";

#[test]
fn a_boundary_a_fault_ends_spends_its_policy_and_stores_nothing() {
    differ_each(
        "m-auto-retry-005",
        str::to_owned,
        EXHAUSTED,
        &[
            (
                "outcome",
                "outcome: serialization-failure",
                "outcome: deadlock",
            ),
            (
                "attempts",
                "attempts:\n  - {outcome: rolledBack, databaseCalls: 2}\n",
                "attempts:\n",
            ),
            ("runs", "runs: 3", "runs: 2"),
            (
                "stored",
                "added: []",
                "added: [{id: 2, owner: Linus, balance: '251.00', version: 2}]",
            ),
        ],
    );
}

#[test]
fn a_count_too_small_for_the_attempts_a_policy_admits_is_found() {
    for (retries, count) in [("2", 5), ("2", 2), ("4294967295", 6)] {
        let (boundary, _checkout) = altered("m-auto-retry-005", |text| {
            let text = once(text, "maxRetries: 2", &format!("maxRetries: {retries}"));
            once(
                &text,
                "databaseCalls: 6",
                &format!("databaseCalls: {count}"),
            )
        });
        boundary.resolve_oracle().unwrap();
        let met = once(
            EXHAUSTED,
            "\ndatabaseCalls: 6",
            &format!("\ndatabaseCalls: {count}"),
        );
        let few =
            format!("boundary: databaseCalls states {count}, fewer than its struck attempts make");
        assert_eq!(found(&boundary, &met)[0], few, "{retries}: {count}");
    }
}

#[test]
fn a_boundary_that_never_opens_runs_no_body() {
    let unopened = "
outcome: boundary-failed
attempts: [{outcome: beginFailed, databaseCalls: 0}]
databaseCalls: 0
runs: 0
reads: []
keys: []
removed: []
added: []";
    differ_each(
        "m-execution-005",
        without_lifecycle,
        unopened,
        &[
            ("outcome", "boundary-failed", "aborted"),
            (
                "attempts",
                "[{outcome: beginFailed, databaseCalls: 0}]",
                "[]",
            ),
            ("attempts", "beginFailed", "rolledBack"),
            ("runs", "runs: 0", "runs: 1"),
        ],
    );
}

#[test]
fn a_release_left_unconfirmed_leaves_its_attempt_committed() {
    let committed = once(COMMITTED, "\nsessionDefault: read-uncommitted", "");
    differ_each(
        "m-execution-lifecycle-010",
        without_lifecycle,
        &committed,
        &[
            (
                "attempts",
                "[{outcome: committed, databaseCalls: 2}]",
                "[{outcome: rolledBack, databaseCalls: 2}]",
            ),
            (
                "attempts",
                "[{outcome: committed, databaseCalls: 2}]",
                "[{outcome: null, databaseCalls: 2}]",
            ),
            (
                "stored",
                "added: [{id: 2, owner: Linus, balance: '251.00', version: 2}]",
                "added: []",
            ),
        ],
    );
}

#[test]
fn a_joined_read_made_outside_the_attempt_is_found() {
    let joined = "
outcome: committed
attempts: [{outcome: committed, databaseCalls: 2}]
databaseCalls: 2
runs: 1
reads: ['250.00', '250.00']
keys: []
removed: []
added: []";
    let outside = "{outcome: committed, databaseCalls: 1}";
    differ_each(
        "m-execution-002",
        without_lifecycle,
        joined,
        &[(
            "attempts",
            "{outcome: committed, databaseCalls: 2}",
            outside,
        )],
    );
}

#[test]
fn an_amended_milestone_is_closed_where_the_one_that_follows_it_starts() {
    const CLOSED: &str = "{bal_id: 2, acct_num: B, val: '200.00', in_z: '2024-02-01T00:00:00Z', \
                          out_z: '2024-03-01T00:00:00Z'}";
    const OPEN: &str = "{bal_id: 2, acct_num: B, val: '201.00', in_z: '2024-03-01T00:00:00Z', \
                        out_z: infinity}";
    let committed = format!(
        "
outcome: committed
attempts: [{{outcome: committed, databaseCalls: 3}}]
databaseCalls: 3
runs: 1
reads: ['200.00']
keys: []
removed: [{{bal_id: 2, acct_num: B, val: '200.00', in_z: '2024-02-01T00:00:00Z', out_z: infinity}}]
added: [{OPEN}, {CLOSED}]"
    );
    let whole = format!("{OPEN}, {CLOSED}");
    let changes = [
        (OPEN, once(OPEN, "'201.00'", "'200.00'")),
        (OPEN, once(OPEN, "acct_num: B", "acct_num: C")),
        (OPEN, once(OPEN, "infinity", "'2024-04-01T00:00:00Z'")),
        (OPEN, once(OPEN, "2024-03-01", "2024-03-02")),
        (CLOSED, once(CLOSED, "'200.00'", "'201.00'")),
        (CLOSED, once(CLOSED, "acct_num: B", "acct_num: C")),
        (CLOSED, once(CLOSED, "2024-02-01", "2024-02-02")),
        (whole.as_str(), OPEN.to_owned()),
        (whole.as_str(), CLOSED.to_owned()),
    ];
    let changes: Vec<_> = changes
        .iter()
        .map(|(stated, changed)| ("stored", *stated, changed.as_str()))
        .collect();
    differ_each(
        "m-temporal-read-011",
        |text| {
            let text = once(text, "given:\n  fault: optimistic-lock-conflict\n", "");
            once(&text, "databaseCalls: 5", "databaseCalls: 3")
        },
        &committed,
        &changes,
    );
}

#[test]
fn keys_are_held_to_the_order_their_sequence_allocates_them_in() {
    const PASSES: &str = "px: {pass: [{id: 100, holder: Bo}, {id: 120, holder: Cy}]}";
    let allocated = format!(
        "
outcome: committed
attempts: [{{outcome: committed, databaseCalls: 2}}]
databaseCalls: 2
runs: 1
reads: []
keys: [100, 110, 120]
tableState: {{{PASSES}}}"
    );
    differ_each(
        "m-pk-gen-025",
        str::to_owned,
        &allocated,
        &[
            ("keys", "[100, 110, 120]", "[110, 100, 120]"),
            ("keys", "[100, 110, 120]", "[100, 110]"),
            ("tableState", PASSES, "px: {pass: [{id: 100, holder: Bo}]}"),
        ],
    );
    let (unstated, _checkout) = altered("m-pk-gen-025", |text| {
        let (kept, stated) = text.split_once("  tableState:\n").unwrap();
        let (_, calls) = stated.split_once("  databaseCalls:").unwrap();
        format!("{kept}  databaseCalls:{calls}")
    });
    unstated.resolve_oracle().unwrap();
    let observed = once(&allocated, &format!("\ntableState: {{{PASSES}}}"), "");
    let found = found(&unstated, &observed);
    assert!(
        found.len() == 1 && found[0].starts_with("stored"),
        "{found:?}"
    );
}
