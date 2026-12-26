//! What a boundary run on a database is held to: the options and role it opened
//! with, the row and keys its body saw, and what its transaction left stored.

#[path = "../../cases/altered.rs"]
mod altered;
#[path = "../../cases/registry.rs"]
mod registry;

use altered::{Checkout, altered, once, without_lifecycle};
use parallax::prelude::*;
use parallax::{BuildError, TypedModel};
use parallax_case_runner::api_calls::{ApiCalls, EntityCalls, Row, TypedCalls};
use parallax_case_runner::case::Case;
use parallax_case_runner::perform::{self, Failure};
use parallax_fixture_db::provisioner;
use registry::models::account::{self, Account, AccountDraft};
use registry::models::balance::{self, Balance};
use registry::models::pass::{self, Pass};

/// The observations in which a run of `case` differs from it, over the structs
/// of `mirror`.
fn differing(
    (case, _checkout): (Case, Checkout),
    mirror: fn() -> Result<TypedModel, BuildError>,
    calls: TypedCalls,
) -> Result<Vec<String>, Failure> {
    let case = case.mirrored_by(mirror().unwrap()).unwrap();
    let observed = perform::run(&case, &calls.into(), &provisioner())?;
    Ok(match case.grade(&observed) {
        Ok(()) => Vec::new(),
        Err(found) => found
            .iter()
            .map(|found| found.split(": ").next().unwrap().to_owned())
            .collect(),
    })
}

/// The calls on account `id`, amended by `assign`.
fn accounts(
    id: i64,
    assign: impl Fn(&mut AccountDraft, &Row) -> Result<(), String> + 'static,
) -> TypedCalls {
    let accounts = EntityCalls::new(
        |ids| Account::filter(|a| a.id.is_in(ids)),
        |_| Err("the case inserts nothing".to_owned()),
        assign,
    );
    ApiCalls::typed()
        .read(move || Account::filter(|a| a.id.eq(id)))
        .objects(accounts)
}

fn second() -> TypedCalls {
    accounts(2, |draft, row| row.assign("balance", &mut draft.balance))
}

/// How a run of the account case `id` as `change` rewrites it differs.
fn run(id: &str, change: impl FnOnce(&str) -> String) -> Vec<String> {
    differing(altered(id, change), account::model, second()).unwrap()
}

/// `text` with every one of `count` places stating `stated` changed alike, so
/// that the lifecycle still follows from the options.
fn alike(text: &str, count: usize, stated: &str, changed: &str) -> String {
    assert_eq!(text.matches(stated).count(), count, "{stated}");
    text.replace(stated, changed)
}

#[test]
fn a_boundary_opens_with_the_options_each_placement_states() {
    let unit = run("m-auto-retry-012", |text| {
        alike(text, 2, "maxRetries: 1", "maxRetries: 4")
    });
    assert_eq!(unit, [""; 0]);
    let delayed = run("m-auto-retry-012", |text| {
        let uow = "retry: {maxRetries: 1, backoff: {maxDelay: 1.14}}";
        let text = once(text, "retry: {maxRetries: 1}", uow);
        once(&text, "maxDelay: 1.0}", "maxDelay: 1.14}")
    });
    assert_eq!(delayed, [""; 0]);
    let access = run("m-auto-retry-014", |text| {
        let text = once(text, "    accessMode: read-only\n", "");
        let writes = "accessMode: read-write, concurrency: optimistic, retry";
        once(&text, "accessMode: read-only, retry", writes)
    });
    assert_eq!(access, [""; 0]);
    for (stated, changed) in [
        ("maxRetries: 2", "maxRetries: 5"),
        ("concurrency: locking", "concurrency: optimistic"),
        ("isolation: repeatable-read", "isolation: serializable"),
    ] {
        let root = run("m-execution-001", |text| alike(text, 2, stated, changed));
        assert_eq!(root, [""; 0], "{changed}");
    }
}

#[test]
fn a_boundary_that_opens_otherwise_than_its_lifecycle_states_is_found() {
    for (id, option) in [
        ("m-auto-retry-014", "    accessMode: read-only\n"),
        ("m-execution-001", "    concurrency: locking\n"),
        ("m-execution-001", "    isolation: repeatable-read\n"),
    ] {
        let found = run(id, |text| once(text, option, ""));
        assert_eq!(found, ["executionLifecycle"], "{id}: {option}");
    }
}

/// A passed context opens no invocation, so what the case states of one is left
/// out here.
#[test]
fn what_follows_a_join_runs_in_the_transaction_it_joined() {
    for id in [
        "m-execution-002",
        "m-execution-lifecycle-006",
        "m-auto-retry-015",
    ] {
        assert_eq!(run(id, without_lifecycle), [""; 0], "{id}");
    }
}

/// Each role reads and writes the case's tables only where its principal takes
/// it.
#[test]
fn a_principal_s_boundary_runs_as_the_role_its_fixture_names() {
    for fixture in ["role-a", "role-b"] {
        let found = run("m-execution-authority-001", |text| {
            text.replace("role-a", fixture)
        });
        assert_eq!(found, [""; 0], "{fixture}");
    }
}

#[test]
fn an_amendment_is_stored_only_where_its_boundary_commits() {
    for outcome in ["committed", "aborted"] {
        let found = run("m-unit-work-004", |text| {
            once(text, "outcome: aborted", &format!("outcome: {outcome}"))
        });
        assert_eq!(found, [""; 0], "{outcome}");
    }
    let twice = run("m-unit-work-004", |text| {
        let text = once(text, "outcome: aborted", "outcome: committed");
        let text = once(&text, "databaseCalls: 3", "databaseCalls: 4");
        once(&text, "then:\n", "    - action: amend\nthen:\n")
    });
    assert_eq!(twice, [""; 0]);
    let balances = EntityCalls::new(
        |ids| Balance::filter(|b| b.id.is_in(ids)),
        |_| Err("the case inserts nothing".to_owned()),
        |draft, row| row.assign("value", &mut draft.value),
    );
    let unfaulted = altered("m-temporal-read-011", |text| {
        let text = once(text, "given:\n  fault: optimistic-lock-conflict\n", "");
        once(&text, "databaseCalls: 5", "databaseCalls: 3")
    });
    let calls = ApiCalls::typed()
        .read(|| Balance::filter(|b| b.id.eq(2)))
        .objects(balances);
    let found = differing(unfaulted, balance::model, calls).unwrap();
    assert_eq!(found, [""; 0]);
}

#[test]
fn a_key_stated_out_of_its_turn_is_found() {
    let passes = EntityCalls::new(
        |ids| Pass::filter(|p| p.id.is_in(ids)),
        |row| {
            Ok(Pass {
                id: row.get("id")?,
                holder: row.get("holder")?,
            })
        },
        |_, _| Err("the case amends nothing".to_owned()),
    );
    let skipped = altered("m-pk-gen-025", |text| once(text, "id: 120", "id: 110"));
    let calls = ApiCalls::typed().objects(passes.allocating());
    let found = differing(skipped, pass::model, calls).unwrap();
    assert_eq!(found, ["tableState"]);
}

#[test]
fn a_body_that_reads_another_row_is_found() {
    let case = altered("m-auto-retry-012", str::to_owned);
    let another = accounts(1, |_, _| Err("the case amends nothing".to_owned()));
    let found = differing(case, account::model, another).unwrap();
    assert_eq!(found, ["reads"]);
}

/// `m-unit-work-004` states that its boundary aborts, which a body that cannot
/// perform its actions is not.
#[test]
fn a_body_that_fails_ahead_of_its_abort_reports_no_outcome() {
    let failing = |calls| {
        let case = altered("m-unit-work-004", str::to_owned);
        differing(case, account::model, calls)
            .unwrap_err()
            .to_string()
    };
    let refused = failing(accounts(2, |_, _| Err("no draft".to_owned())));
    assert_eq!(refused, "no draft");
    let lost = failing(accounts(2, |_, _| Ok(())));
    assert!(lost.starts_with("the typed calls state balance"), "{lost}");
}
