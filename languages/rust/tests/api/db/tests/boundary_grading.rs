//! What a boundary run on a database is held to: the options and role it opened
//! with, the row and keys its body saw, how its attempts ended under a fault or
//! without one, and what its transaction left stored.

#[path = "../../cases/altered.rs"]
mod altered;
#[path = "../../cases/registry.rs"]
mod registry;

use std::error::Error;
use std::thread;

use altered::{Checkout, altered, once, without_lifecycle};
use parallax::prelude::*;
use parallax::{BuildError, TypedModel};
use parallax_case_runner::api_calls::{ApiCalls, EntityCalls, Row, TypedCalls};
use parallax_case_runner::case::Case;
use parallax_case_runner::observations::Observations;
use parallax_case_runner::perform::{self, Failure};
use parallax_fixture_db::{PINNED_POSTGRES, Route, TestDatabase, provisioner};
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
    let named = |found: String| found.split(": ").next().unwrap().to_owned();
    Ok(graded(&case, &observed).into_iter().map(named).collect())
}

/// Each respect in which `observed` differs from `case`.
fn graded(case: &Case, observed: &Observations) -> Vec<String> {
    match case.grade(observed) {
        Ok(()) => Vec::new(),
        Err(found) => found.iter().map(str::to_owned).collect(),
    }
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

fn passes() -> TypedCalls {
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
    ApiCalls::typed().objects(passes.allocating())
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
    for id in ["m-execution-002", "m-execution-lifecycle-006"] {
        assert_eq!(run(id, without_lifecycle), [""; 0], "{id}");
    }
}

/// Each role reads and writes the case's tables only where its principal takes
/// it.
#[test]
fn a_principal_s_boundary_runs_as_the_role_its_fixture_names() {
    for fixture in ["role-a", "role-b"] {
        let found = run("m-execution-authority-001", |text| {
            let selecting = "      actorIdentity: {kind: subject, value: alice}\n      \
                             databaseAuthorization: role-a\n";
            once(text, selecting, "").replace("role-a", fixture)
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
    let skipped = altered("m-pk-gen-025", |text| once(text, "id: 120", "id: 110"));
    let found = differing(skipped, pass::model, passes()).unwrap();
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

/// How many attempts a fault strikes follows from the outcome and the policy,
/// not from which case states it.
#[test]
fn a_fault_strikes_as_often_as_the_outcome_and_the_policy_have_it() {
    type Change = fn(&str) -> String;
    let changed: [(&str, Change); 6] = [
        ("m-auto-retry-021", |text| {
            let text = once(text, ", retryDeadlocks: false", "");
            once(&text, "databaseCalls: 2", "databaseCalls: 6")
        }),
        ("m-auto-retry-021", |text| {
            let text = once(text, "maxRetries: 2", "maxRetries: 5");
            once(&text, "serialization-failure\nwhen", "deadlock\nwhen")
                .replace("outcome: serialization-failure", "outcome: deadlock")
        }),
        ("m-concurrency-010", |text| {
            let text = once(text, "maxRetries: 0", "maxRetries: 1");
            once(&text, "databaseCalls: 2", "databaseCalls: 4")
        }),
        ("m-concurrency-010", |text| {
            let unretried = "maxRetries: 3, retryOptimisticConflicts: false";
            once(text, "maxRetries: 0", unretried)
        }),
        ("m-auto-retry-001", |text| {
            once(text, "fault: serialization-failure", "fault: deadlock")
        }),
        ("m-auto-retry-001", |text| {
            let text = once(text, "then:\n", "    - action: read\nthen:\n");
            once(&text, "databaseCalls: 4", "databaseCalls: 5")
        }),
    ];
    for (id, change) in changed {
        assert_eq!(run(id, change), [""; 0], "{id}");
    }
}

/// A fault meets the write of an attempt and none of its key reservations, which
/// no rollback gives back.
#[test]
fn a_replay_inserts_the_keys_that_follow_those_its_struck_attempt_took() {
    let whole = altered("m-pk-gen-025", |text| {
        let text = once(text, "when:\n", "given:\n  fault: deadlock\nwhen:\n");
        let text = once(&text, "id: 100", "id: 130");
        let text = once(&text, "id: 120", "id: 150");
        once(&text, "databaseCalls: 2", "databaseCalls: 4")
    });
    let found = differing(whole, pass::model, passes()).unwrap();
    assert_eq!(found, [""; 0]);
    let within = altered("m-pk-gen-025", |text| {
        let (kept, rest) = text
            .split_once("    - action: allocate\n      note: 110")
            .unwrap();
        let (_, then) = rest.split_once("then:\n").unwrap();
        let text = format!("{kept}then:\n{then}");
        let given = "given:\n  fault: deadlock\nwhen:\n  uow:\n    retry: {maxRetries: 3}\n";
        let text = once(&text, "when:\n", given);
        let text = once(&text, "outcome: committed", "outcome: deadlock");
        let rows = "pass:\n        - { id: 100, holder: Bo }\n        - { id: 120, holder: Cy }\n";
        let text = once(&text, rows, "pass: []\n");
        once(&text, "databaseCalls: 2", "databaseCalls: 6")
    });
    let found = differing(within, pass::model, passes()).unwrap();
    assert_eq!(found, [""; 0]);
}

/// Has the server end the one session named `application`, and waits until it
/// has.
async fn end_session(control: &TestDatabase, application: &str) {
    let ended = format!(
        "select pg_terminate_backend(pid, 10000) from pg_stat_activity \
         where application_name = '{application}'"
    );
    assert_eq!(control.query(&ended).await, [[Some("t".to_owned())]]);
}

/// Runs `work` to its end within a call that cannot await it.
fn blocking_on(work: impl Future<Output = ()> + Send) {
    let runtime = tokio::runtime::Handle::current();
    thread::scope(|scope| {
        scope.spawn(|| runtime.block_on(work));
    });
}

/// `m-unit-work-004` less its last read, so that its aborted write is still
/// unsent and no statement follows the loss of its session.
#[tokio::test(flavor = "multi_thread")]
async fn a_rollback_that_fails_is_no_rollback() {
    let (case, _checkout) = altered("m-unit-work-004", |text| {
        let (kept, _) = text
            .split_once("    - action: read\n      note: a dependent")
            .unwrap();
        format!("{kept}then:\n  outcome: aborted\n  databaseCalls: 1\n")
    });
    let case = case.mirrored_by(account::model().unwrap()).unwrap();
    for lost in [false, true] {
        let provisioner = provisioner();
        let set_up = case.set_up(&provisioner).await.unwrap();
        let application = set_up.database().unwrap().application_name(Route::Writer);
        let control = provisioner.provision(&PINNED_POSTGRES).await;
        let calls = accounts(2, move |draft, row| {
            if lost {
                blocking_on(end_session(&control, &application));
            }
            row.assign("balance", &mut draft.balance)
        });
        let observed = set_up.perform(&calls.into()).await.unwrap();
        let found = graded(&case, &observed);
        if lost {
            let [only] = &found[..] else {
                panic!("{found:?}");
            };
            let failed = only.starts_with("attempts: ") && only.contains("rollbackFailed");
            assert!(failed, "{only}");
        } else {
            assert_eq!(found, [""; 0]);
        }
    }
}

/// What fails performing the faulted case `id`, as `change` rewrites it, over a
/// database `disrupt` left, and each cause under it.
async fn failing(
    id: &str,
    change: impl FnOnce(&str) -> String,
    disrupt: impl AsyncFnOnce(&TestDatabase),
) -> String {
    let (case, _checkout) = altered(id, change);
    let case = case.mirrored_by(account::model().unwrap()).unwrap();
    let set_up = case.set_up(&provisioner()).await.unwrap();
    disrupt(set_up.database().unwrap()).await;
    let failed = set_up.perform(&second().into()).await;
    let Err(Failure::Parallax(error)) = failed else {
        panic!("{id}: no call of the run failed");
    };
    let causes = std::iter::successors(Some(&error as &(dyn Error + 'static)), |&cause| {
        cause.source()
    });
    let causes: Vec<_> = causes.map(ToString::to_string).collect();
    causes.join("\n")
}

/// Has the server take no new connection to `database` and end the one its root
/// holds. The server refuses the first of these on a session of that database.
async fn close_to_connections(database: &TestDatabase) {
    let named = database.query("select current_database()").await;
    let name = named[0][0].as_ref().unwrap();
    let elsewhere = provisioner().provision(&PINNED_POSTGRES).await;
    let closed = format!("alter database {name} with allow_connections false");
    elsewhere.query(&closed).await;
    end_session(&elsewhere, &database.application_name(Route::Writer)).await;
}

/// `text` run for a principal. Its role is taken on the server as a connection is
/// checked out, so no lost session is granted unnoticed.
fn for_a_principal(text: &str) -> String {
    let actor = "when:\n  actorIdentity: {kind: subject, value: alice}\n  \
                 databaseAuthorization: role-a\n";
    once(text, "when:\n", actor)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failure_the_fault_did_not_raise_is_not_the_outcome_it_ends_in() {
    type Change = fn(&str) -> String;
    let refused: [(&str, Change); 4] = [
        ("m-execution-005", for_a_principal),
        ("m-execution-lifecycle-008", for_a_principal),
        ("m-execution-lifecycle-009", str::to_owned),
        ("m-auto-retry-004", str::to_owned),
    ];
    for (id, change) in refused {
        let failure = failing(id, change, close_to_connections).await;
        assert!(!failure.contains("injected by the case"), "{id}: {failure}");
    }
    let refusing = "create function refuse() returns trigger language plpgsql
            as $$ begin raise exception 'refused at the commit'; end $$;
        create constraint trigger refusing after update on px.account
            deferrable initially deferred for each row execute function refuse()";
    let refuse = async |database: &TestDatabase| drop(database.query(refusing).await);
    let failure = failing("m-execution-lifecycle-010", str::to_owned, refuse).await;
    assert!(failure.contains("refused at the commit"), "{failure}");
}

/// The fault is spent on the first attempt, so the conflict that ends the replay
/// is the server's.
#[tokio::test(flavor = "multi_thread")]
async fn a_conflict_that_ends_a_replay_is_not_the_one_the_fault_raised() {
    let keeping = "create function keep() returns trigger language plpgsql
            as $$ begin return null; end $$;
        create trigger keeping before update on px.account
            for each row execute function keep()";
    let keep = async |database: &TestDatabase| drop(database.query(keeping).await);
    let failure = failing("m-concurrency-025", str::to_owned, keep).await;
    assert!(failure.contains("affected 0"), "{failure}");
}
