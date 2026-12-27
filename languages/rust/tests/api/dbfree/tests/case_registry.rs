//! The registry of the suite's cases: which tests its harness makes, how a
//! runner selects them, and what fails one.

#[path = "../../cases/altered.rs"]
mod altered;
#[path = "../../cases/registry.rs"]
mod registry;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

use libtest_mimic::{Arguments, Conclusion, Failed};
use parallax::prelude::*;
use parallax::{BuildError, Numeric};
use parallax_case_runner::api_calls::{ApiCalls, Form, RecordedDifference, TypedCalls};
use parallax_case_runner::case::Case;
use parallax_case_runner::claim::{Claim, Exclusion, claimed_cases};
use parallax_yaml_json::{JsonValue, parse_yaml};

use altered::{altered, once, without_lifecycle};
use registry::models::account::{self, Account};
use registry::models::animal::{self, Cat, Dog, Pet};
use registry::models::orders::{self, Order};
use registry::models::predicate_traversal::{self, Car, Parking};
use registry::models::shared_local_name::archive::SharedVariant;
use registry::models::{
    buffered_sequence, contact, pass, scalar_collections, shared_local_name, shipment,
    unchanged_milestone,
};
use registry::{CaseRegistry, Pair, Placement, case_registry};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../..")
        .canonicalize()
        .unwrap()
}

/// The cases a difference leaves out in both forms, and that difference.
const LEFT_OUT: [(RecordedDifference, &[&str]); 2] = [
    (
        RecordedDifference::StructUpdateEditsPlainValues,
        &[
            "m-edit-001",
            "m-edit-002",
            "m-edit-003",
            "m-edit-004",
            "m-edit-007",
            "m-edit-008",
            "m-edit-012",
        ],
    ),
    (
        RecordedDifference::InsertsTakeConstructedValues,
        &["m-unit-work-018", "m-unit-work-019"],
    ),
];

/// What the suite does with a case in one form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Answer {
    Run,
    LeftOut(RecordedDifference),
}

/// The suite's one answer for each case in each form the registry holds it in.
struct Answers(HashMap<(&'static str, Form), Answer>);

impl Answers {
    fn read() -> Self {
        let registry = case_registry();
        let answers = registry.pairs().unwrap().map(|pair| {
            let answer = match pair.placement {
                Placement::Unreachable(_, difference) => Answer::LeftOut(difference),
                Placement::Typed { .. } | Placement::Wire => Answer::Run,
            };
            ((pair.case, pair.form()), answer)
        });
        Self(answers.collect())
    }

    /// The answers for the case `id` in the Typed form and the Wire form.
    fn of(&self, id: &str) -> [Option<Answer>; 2] {
        [Form::Typed, Form::Wire].map(|form| self.0.get(&(id, form)).copied())
    }
}

#[test]
fn every_read_scenario_and_edit_only_the_suite_can_run_is_answered_once_in_each_form() {
    let answers = Answers::read();
    let cases = claimed_cases(&root()).unwrap();
    let left_out: BTreeMap<_, _> = LEFT_OUT
        .iter()
        .flat_map(|(difference, ids)| ids.iter().map(|id| (*id, *difference)))
        .collect();
    let mut answered = BTreeSet::new();
    for shape in ["read", "scenario", "edit"] {
        let cases = cases
            .iter()
            .filter(|case| case.shape == shape && case.on_api_lane());
        let mut stated = 0;
        for case in cases {
            stated += 1;
            let id = case.id().unwrap();
            let owed = left_out.get(id);
            let owed = owed.map_or(Answer::Run, |difference| Answer::LeftOut(*difference));
            assert_eq!(answers.of(id), [Some(owed); 2], "{}", case.reference);
            answered.insert(id);
        }
        assert!(stated > 0, "the corpus states a {shape} on the lane");
    }
    let unstated = left_out.keys().filter(|id| !answered.contains(*id));
    assert_eq!(unstated.collect::<Vec<_>>(), Vec::<&&str>::new());
}

/// What performing a boundary meets.
#[derive(Debug, PartialEq, Eq)]
enum Reach {
    Performed,
    /// A join states what passing a context cannot select or deliver.
    JoinedOtherwise,
    /// A step allocates a key ahead of an insertion, which no Wire call does.
    AllocatedAhead,
}

/// What performing `case` through the Wire calls meets.
fn reach(case: &Case) -> Reach {
    match case.check_calls(&ApiCalls::wire()) {
        Ok(()) => Reach::Performed,
        Err(refusal) => match refusal.to_string() {
            joined if joined.starts_with("passing a context") => Reach::JoinedOtherwise,
            allocated if allocated == "no call allocates a key ahead of its insertion" => {
                Reach::AllocatedAhead
            }
            other => panic!("{}: {other}", case.reference),
        },
    }
}

/// The registry lists the boundaries by ID, and `reach` reads what each states.
#[test]
fn a_boundary_is_run_once_and_left_out_of_each_form_that_cannot_perform_it() {
    let answers = Answers::read();
    let cases = claimed_cases(&root()).unwrap();
    let joins = Some(Answer::LeftOut(RecordedDifference::JoinsPassTheContext));
    let ahead = Some(Answer::LeftOut(
        RecordedDifference::WireAllocatesKeysOnInsert,
    ));
    let mut reached = Vec::new();
    for case in cases.iter().filter(|case| case.shape == "boundary") {
        let reach = reach(case);
        let owed = match reach {
            Reach::Performed => [Some(Answer::Run), None],
            Reach::JoinedOtherwise => [joins; 2],
            Reach::AllocatedAhead => [Some(Answer::Run), ahead],
        };
        assert_eq!(answers.of(case.id().unwrap()), owed, "{}", case.reference);
        reached.push(reach);
    }
    for reach in [
        Reach::Performed,
        Reach::JoinedOtherwise,
        Reach::AllocatedAhead,
    ] {
        assert!(reached.contains(&reach), "no boundary is {reach:?}");
    }
}

#[test]
fn a_changed_step_or_oracle_moves_a_boundary_between_run_and_left_out() {
    type Change = fn(&str) -> String;
    const ALICE: &str = "      actorIdentity: {kind: subject, value: alice}\n";
    const BOB: &str = "      actorIdentity: {kind: subject, value: bob}\n";
    const LOGIN: &str = "      actorIdentity: {kind: database-login}\n";
    const ROLE: &str = "      databaseAuthorization: role-a\n";
    let changed: [(&str, Change, Reach); 7] = [
        (
            "m-execution-authority-001",
            |text| once(text, &[ALICE, ROLE].concat(), ""),
            Reach::JoinedOtherwise,
        ),
        (
            "m-execution-authority-005",
            |text| once(text, LOGIN, ""),
            Reach::JoinedOtherwise,
        ),
        (
            "m-execution-authority-002",
            |text| {
                let text = once(text, &[BOB, ROLE].concat(), "");
                let text = once(&text, "outcome: authority-mismatch", "outcome: committed");
                once(&text, "databaseCalls: 1", "databaseCalls: 2")
            },
            Reach::JoinedOtherwise,
        ),
        ("m-execution-002", without_lifecycle, Reach::JoinedOtherwise),
        (
            "m-auto-retry-015",
            |text| {
                let text = without_lifecycle(text);
                let selects = text.lines().find(|line| line.starts_with("      retry: "));
                once(&text, &format!("{}\n", selects.unwrap()), "")
            },
            Reach::JoinedOtherwise,
        ),
        (
            "m-execution-lifecycle-006",
            without_lifecycle,
            Reach::JoinedOtherwise,
        ),
        (
            "m-pk-gen-025",
            |text| {
                let start = text.find("    - action: allocate").unwrap();
                let end = text.find("then:\n").unwrap();
                let text = [&text[..start], "    - action: read\n", &text[end..]].concat();
                let model = "model: models/pk-key-sequence.yaml";
                once(&text, model, "model: models/account.yaml")
            },
            Reach::AllocatedAhead,
        ),
    ];
    for (id, change, authored) in changed {
        assert_eq!(reach(&altered(id, str::to_owned).0), authored, "{id}");
        assert_eq!(reach(&altered(id, change).0), Reach::Performed, "{id}");
    }
}

/// The binding hands a joining function the transaction's context, so no call
/// takes a selection, whether or not it repeats what the transaction has.
#[test]
fn a_join_that_selects_is_refused_whatever_it_selects() {
    for (selector, stated) in [
        ("accessMode", &["read-only", "read-write"][..]),
        ("isolation", &["repeatable-read", "read-committed"]),
        ("concurrency", &["locking", "optimistic"]),
        ("retry", &["{maxRetries: 10}", "{maxRetries: 0}"]),
        (
            "actorIdentity",
            &["{kind: database-login}", "{kind: subject, value: alice}"],
        ),
        ("databaseAuthorization", &["role-a"]),
    ] {
        for stated in stated {
            let (case, _checkout) = altered("m-execution-002", |text| {
                let join = "- action: join";
                let selecting = format!("{join}\n      {selector}: {stated}");
                once(&without_lifecycle(text), join, &selecting)
            });
            let refusal = case.check_calls(&ApiCalls::wire()).unwrap_err();
            assert_eq!(
                refusal.to_string(),
                format!("passing a context selects no {selector}, which a join states"),
                "{stated}"
            );
        }
    }
}

#[test]
fn an_option_or_actor_that_nothing_takes_as_stated_is_refused() {
    let unread = |place: &str| format!("{place} states novel, which nothing reads");
    let finer = || "a backoff's baseDelay is no delay".to_owned();
    let root = "    isolation: repeatable-read\n";
    let uow = "    retry: {maxRetries: 1}\n";
    let actor = "  actorIdentity: {kind: database-login}\n";
    for (id, option, stated, refusal) in [
        (
            "m-execution-001",
            root,
            "    novel: 1\n",
            unread("databaseOptions"),
        ),
        (
            "m-execution-001",
            "    retry: {maxRetries: 2}\n",
            "    retry: {novel: 1}\n",
            unread("a retry policy"),
        ),
        (
            "m-execution-authority-005",
            "when:\n",
            "given:\n  databaseOptions:\n    retry: {backoff: {baseDelay: 0.0080000001}}\nwhen:\n",
            finer(),
        ),
        (
            "m-auto-retry-012",
            uow,
            "    novel: 1\n",
            unread("when.uow"),
        ),
        (
            "m-auto-retry-012",
            uow,
            "    retry: {backoff: {novel: 1}}\n",
            unread("a backoff"),
        ),
        (
            "m-execution-authority-005",
            "when:\n",
            "when:\n  uow:\n    retry: {backoff: {baseDelay: 0.0080000001}}\n",
            finer(),
        ),
        (
            "m-auto-retry-012",
            uow,
            "    accessMode: read-only\n    concurrency: optimistic\n",
            "a read-only invocation requests no concurrency preference".to_owned(),
        ),
        (
            "m-execution-authority-005",
            actor,
            "  actorIdentity: {kind: database-login, novel: 1}\n",
            unread("actorIdentity"),
        ),
    ] {
        let (case, _checkout) = altered(id, |text| {
            once(text, &format!("\n{option}"), &format!("\n{stated}"))
        });
        let refused = case.check_calls(&ApiCalls::wire()).unwrap_err();
        assert_eq!(refused.to_string(), refusal, "{id}: {stated}");
    }
}

#[test]
fn a_policy_s_numbers_are_taken_as_stated() {
    for policy in [
        "maxRetries: 10.0",
        "backoff: {maxDelay: 0.008000001}",
        "backoff: {maxDelay: 1.14}",
        "backoff: {maxDelay: 2}",
        "backoff: {maxDelay: 2.0}",
    ] {
        let (case, _checkout) = altered("m-auto-retry-012", |text| {
            once(
                text,
                "retry: {maxRetries: 1}",
                &format!("retry: {{{policy}}}"),
            )
        });
        assert_eq!(reach(&case), Reach::Performed, "{policy}");
    }
}

#[test]
fn a_boundary_no_call_can_end_or_begin_as_stated_is_refused() {
    type Change = fn(&str) -> String;
    let stated: [(&str, Change, &str); 7] = [
        (
            "m-auto-retry-012",
            |text| {
                let committed = "then:\n  outcome: committed";
                once(text, committed, "then:\n  outcome: authority-mismatch")
            },
            "no boundary Rust opens without a fault ends in authority-mismatch",
        ),
        (
            "m-unit-work-036",
            |text| {
                let text = once(text, "    postgres: committed\n", "");
                once(&text, "    postgres: 2\n", "")
            },
            "the case states no outcome on postgres",
        ),
        (
            "m-auto-retry-004",
            |text| {
                let ended = "outcome: serialization-failure";
                once(text, ended, "outcome: deadlock")
            },
            "no boundary Rust opens under the case's fault ends in deadlock",
        ),
        (
            "m-execution-lifecycle-010",
            |text| {
                let text = without_lifecycle(text);
                let text = once(&text, "outcome: committed", "outcome: boundary-failed");
                once(&text, "databaseCalls: 2", "databaseCalls: 0")
            },
            "no boundary Rust opens under the case's fault ends in boundary-failed",
        ),
        (
            "m-auto-retry-001",
            |text| once(text, "fault: serialization-failure", "fault: novel"),
            "no fault is spelled \"novel\"",
        ),
        (
            "m-auto-retry-001",
            |text| once(text, "fault: serialization-failure", "fault: null"),
            "no fault is spelled Null",
        ),
        (
            "m-unit-work-036",
            |text| once(text, "- action: read", "- action: join"),
            "an amend follows no read of the object it edits",
        ),
    ];
    for (id, change, refusal) in stated {
        let (case, _checkout) = altered(id, change);
        let refused = case.check_calls(&ApiCalls::wire());
        assert_eq!(refused.unwrap_err().to_string(), refusal, "{id}");
    }
}

/// A fault of the work is outlasted only by a replay, one of the opening by none,
/// and one of the release follows a commit.
#[test]
fn a_boundary_its_fault_and_policy_cannot_end_as_stated_is_refused() {
    type Change = fn(&str) -> String;
    let ended: [(&str, &str, Change); 9] = [
        ("m-unit-work-004", "aborted", |text| {
            let fault = "given:\n  fault: connection-cleanup-failure\nwhen:\n";
            once(text, "when:\n", fault)
        }),
        ("m-unit-work-004", "aborted", |text| {
            once(text, "when:\n", "given:\n  fault: deadlock\nwhen:\n")
        }),
        ("m-execution-005", "committed", |text| {
            opened(text, "committed")
        }),
        ("m-execution-lifecycle-008", "aborted", |text| {
            opened(text, "aborted")
        }),
        ("m-execution-lifecycle-009", "committed", |text| {
            opened(text, "committed")
        }),
        ("m-auto-retry-001", "committed", |text| {
            once(text, "  uow:\n", "  uow:\n    retry: {maxRetries: 0}\n")
        }),
        ("m-auto-retry-001", "committed", |text| {
            let retry = "  uow:\n    retry: {retryDeadlocks: false}\n";
            once(text, "  uow:\n", retry)
        }),
        ("m-auto-retry-001", "committed", |text| {
            once(
                text,
                "fault: serialization-failure",
                "fault: lock-wait-timeout",
            )
        }),
        ("m-concurrency-025", "committed", |text| {
            let retry = "maxRetries: 1, retryOptimisticConflicts: false";
            once(text, "maxRetries: 1", retry)
        }),
    ];
    for (id, outcome, change) in ended {
        let (case, _checkout) = altered(id, change);
        let refused = case.check_calls(&ApiCalls::wire()).unwrap_err().to_string();
        let refusal = format!("no boundary Rust opens under the case's fault ends in {outcome}");
        assert_eq!(refused, refusal, "{id}");
    }
}

/// `text`, a case whose boundary never opens, as one that opens and ends in
/// `outcome`.
fn opened(text: &str, outcome: &str) -> String {
    let text = without_lifecycle(text);
    let ended = format!("outcome: {outcome}");
    let text = once(&text, "outcome: boundary-failed", &ended);
    once(&text, "databaseCalls: 0", "databaseCalls: 1")
}

#[test]
fn a_boundary_reads_the_row_its_model_has_for_it() {
    let boundary = Case::identified(&root(), "m-unit-work-004").unwrap();
    let boundary = boundary.mirrored_by(account::model().unwrap()).unwrap();
    let checked = |id: i64| {
        let calls = ApiCalls::typed().read(move || Account::filter(|a| a.id.eq(id)));
        boundary.check_calls(&calls.into())
    };
    checked(2).unwrap();
    let drift = checked(1).unwrap_err().to_string();
    assert!(drift.starts_with("the typed query is"), "{drift}");
}

#[test]
fn every_registered_case_is_named_by_the_id_of_one_the_corpus_holds() {
    let cases = Case::all(&root()).unwrap();
    let ids: BTreeSet<_> = cases.iter().filter_map(Case::id).collect();
    let registry = case_registry();
    let unknown: Vec<_> = registry
        .pairs()
        .unwrap()
        .filter(|pair| !ids.contains(pair.case))
        .map(Pair::name)
        .collect();
    assert_eq!(unknown, Vec::<String>::new());
}

fn account_two() -> TypedCalls {
    ApiCalls::typed().read(|| Account::filter(|a| a.id.eq(2)))
}

fn first_order() -> TypedCalls {
    ApiCalls::typed().read(|| Order::filter(|o| o.id.eq(1)).include(|o| o.items().order()))
}

#[test]
fn a_pair_placed_twice_is_refused() {
    let locking = &["m-concurrency-046"];
    let both = || CaseRegistry::default().typed_and_wire(account::model, account_two, locking);
    let refused = |registry: CaseRegistry| registry.pairs().err();
    assert_eq!(refused(both()), None);
    assert_eq!(
        refused(both().typed(account::model, account_two, locking)),
        Some("typed::m-concurrency-046 is registered twice".to_owned())
    );
    assert_eq!(
        refused(
            CaseRegistry::default()
                .typed(account::model, account_two, locking)
                .unreachable(RecordedDifference::JoinsPassTheContext, locking)
        ),
        Some("typed::m-concurrency-046 is registered twice".to_owned())
    );
}

fn check(case: &Case, calls: &ApiCalls) -> Result<(), Failed> {
    Ok(case.check_calls(calls)?)
}

/// What the harness of `registry` concludes and writes when a runner passes it
/// `arguments`.
fn harness(registry: &CaseRegistry, name: &str, arguments: &[&str]) -> (Conclusion, String) {
    let log = std::env::temp_dir().join(format!("parallax-{name}-{}.log", std::process::id()));
    let logged = ["cases", "--logfile", log.to_str().unwrap()];
    let arguments = Arguments::from_iter(logged.iter().chain(arguments));
    let conclusion = libtest_mimic::run(&arguments, registry.trials(check).unwrap());
    let written = fs::read_to_string(&log).unwrap();
    fs::remove_file(log).unwrap();
    (conclusion, written)
}

#[test]
fn a_runner_discovers_each_pair_run_and_selects_by_form_and_by_case() {
    let registry = CaseRegistry::default()
        .typed_and_wire(account::model, account_two, &["m-concurrency-046"])
        .typed(orders::model, first_order, &["m-snapshot-read-011"])
        .unreachable(
            RecordedDifference::JoinsPassTheContext,
            &["m-unit-work-035"],
        );
    assert_eq!(registry.pairs().unwrap().count(), 5);
    let (_, listed) = harness(&registry, "listed", &["--list", "--format", "terse"]);
    assert_eq!(
        listed.lines().collect::<Vec<_>>(),
        [
            "typed::m-concurrency-046: test",
            "wire::m-concurrency-046: test",
            "typed::m-snapshot-read-011: test",
        ]
    );
    for (name, arguments, passed) in [
        ("whole", &[][..], 3),
        ("form", &["typed::"], 2),
        ("case", &["m-concurrency-046"], 2),
        ("exact", &["--exact", "wire::m-concurrency-046"], 1),
        ("excluded", &["m-unit-work-035"], 0),
    ] {
        let (conclusion, written) = harness(&registry, name, arguments);
        let counted = (
            conclusion.num_passed,
            conclusion.num_filtered_out,
            conclusion.num_failed,
        );
        assert_eq!(counted, (passed, 3 - passed, 0), "{name}: {written}");
    }
}

mod wider_balance {
    use super::{BuildError, Entity, Numeric, TypedModel};

    #[derive(Entity)]
    #[parallax(
        namespace = "parallax.compatibility",
        table = "account",
        optimistic_locking(version: i32)
    )]
    #[parallax(index("account_owner", attributes(owner)))]
    pub struct Account {
        #[parallax(primary_key)]
        pub id: i64,
        #[parallax(max_length = 64)]
        pub owner: String,
        #[parallax(numeric(20, 2))]
        pub balance: Numeric,
    }

    pub fn model() -> Result<TypedModel, BuildError> {
        TypedModel::builder().entity::<Account>().build()
    }
}

#[test]
fn a_pair_that_fails_says_why_and_fails_alone() {
    let by_owner = || ApiCalls::typed().read(|| Account::filter(|a| a.owner.eq("Linus")));
    let registry = CaseRegistry::default()
        .typed(account::model, by_owner, &["m-concurrency-046"])
        .typed(account::model, account_two, &["m-concurrency-049"])
        .typed(orders::model, first_order, &["m-snapshot-read-999"])
        .typed(
            orders::model,
            first_order,
            &[
                "m-snapshot-read",
                "m-snapshot-read-011-back-reference",
                "m-snapshot-read-011-back-reference-cycle",
            ],
        )
        .typed(wider_balance::model, account_two, &["m-concurrency-045"])
        .typed(orders::model, first_order, &["m-snapshot-read-011"]);
    let (conclusion, written) = harness(&registry, "failures", &["--test-threads", "1"]);
    assert_eq!((conclusion.num_passed, conclusion.num_failed), (2, 6));
    let outcome = |name: &str| {
        let started = format!("test {name} ");
        let line = written.lines().find(|line| line.starts_with(&started));
        line.unwrap().rsplit(' ').next().unwrap().to_owned()
    };
    for (name, reason) in [
        ("typed::m-concurrency-046", "the typed query is"),
        ("typed::m-snapshot-read-999", "0 files name it"),
        ("typed::m-snapshot-read", "0 files name it"),
        (
            "typed::m-snapshot-read-011-back-reference",
            "0 files name it",
        ),
        (
            "typed::m-snapshot-read-011-back-reference-cycle",
            "0 files name it",
        ),
        (
            "typed::m-concurrency-045",
            "the structs do not mirror models/account.yaml",
        ),
    ] {
        assert_eq!(outcome(name), "FAILED", "{written}");
        let reported = written.split(&format!("---- {name} ----")).nth(1).unwrap();
        let reported = reported.split("----").next().unwrap();
        assert!(reported.contains(reason), "{name}: {reported}");
    }
    for name in ["typed::m-concurrency-049", "typed::m-snapshot-read-011"] {
        assert_eq!(outcome(name), "ok", "{written}");
    }
}

/// The checkout's cases named `ids`, in that order.
fn cases(ids: &[&str]) -> Vec<Case> {
    let identified = |id: &&str| Case::identified(&root(), id).unwrap();
    ids.iter().map(identified).collect()
}

fn sampled() -> CaseRegistry {
    CaseRegistry::default()
        .typed(orders::model, first_order, &["m-snapshot-read-011"])
        .typed_and_wire(account::model, account_two, &["m-concurrency-046"])
        .unreachable(
            RecordedDifference::JoinsPassTheContext,
            &["m-unit-work-035"],
        )
        .unreachable_typed(
            RecordedDifference::StructsAlwaysHoldTheirKey,
            &["m-pk-gen-004"],
        )
}

/// [`sampled`] and a case of each difference it leaves out.
fn sampled_of_each_difference() -> CaseRegistry {
    use RecordedDifference::{
        CallsAreCheckedByTheCompiler, FieldsHoldNativeValues, InsertsTakeConstructedValues,
        QueriesNarrowByNamingTheSubtype, SortKeysStateTheirDirection, StructUpdateEditsPlainValues,
        StructsHoldTheirDeclaredMembers, TokensNameTheirEntity, WireAllocatesKeysOnInsert,
    };
    sampled()
        .typed(pass::model, ApiCalls::typed, &["m-pk-gen-025"])
        .unreachable_wire(WireAllocatesKeysOnInsert, &["m-pk-gen-025"])
        .unreachable(StructUpdateEditsPlainValues, &["m-edit-001"])
        .unreachable(InsertsTakeConstructedValues, &["m-unit-work-018"])
        .unreachable_typed(CallsAreCheckedByTheCompiler, &["m-inheritance-041"])
        .unreachable_typed(FieldsHoldNativeValues, &["m-predicate-041"])
        .unreachable_typed(QueriesNarrowByNamingTheSubtype, &["m-inheritance-012"])
        .unreachable_typed(SortKeysStateTheirDirection, &["m-snapshot-read-032"])
        .unreachable_typed(StructsHoldTheirDeclaredMembers, &["m-inheritance-086"])
        .unreachable_typed(TokensNameTheirEntity, &["m-predicate-048"])
}

/// The lines are written out, so one that names another difference or places a
/// form wrongly fails here, even where the committed file was rendered with it.
#[test]
fn a_partition_places_each_claimed_case_once_whatever_order_states_it() {
    let mut claimed = cases(&[
        "m-unit-work-035",
        "m-pk-gen-004",
        "m-snapshot-read-011",
        "m-predicate-001",
        "m-concurrency-046",
        "m-pk-gen-025",
        "m-edit-001",
        "m-unit-work-018",
        "m-inheritance-041",
        "m-predicate-041",
        "m-inheritance-012",
        "m-snapshot-read-032",
        "m-inheritance-086",
        "m-predicate-048",
    ]);
    let rendered = "\
m-concurrency-046: {typed: exercised, wire: exercised}
m-edit-001: {typed: {unreachable: struct-update-edits-plain-values}, wire: {unreachable: struct-update-edits-plain-values}}
m-inheritance-012: {typed: {unreachable: queries-narrow-by-naming-the-subtype}, wire: already-covered}
m-inheritance-041: {typed: {unreachable: calls-are-checked-by-the-compiler}, wire: already-covered}
m-inheritance-086: {typed: {unreachable: structs-hold-their-declared-members}, wire: already-covered}
m-pk-gen-004: {typed: {unreachable: structs-always-hold-their-key}, wire: already-covered}
m-pk-gen-025: {typed: exercised, wire: {unreachable: wire-allocates-keys-on-insert}}
m-predicate-001: {typed: already-covered, wire: already-covered}
m-predicate-041: {typed: {unreachable: fields-hold-native-values}, wire: already-covered}
m-predicate-048: {typed: {unreachable: tokens-name-their-entity}, wire: already-covered}
m-snapshot-read-011: {typed: exercised, wire: already-covered}
m-snapshot-read-032: {typed: {unreachable: sort-keys-state-their-direction}, wire: already-covered}
m-unit-work-018: {typed: {unreachable: inserts-take-constructed-values}, wire: {unreachable: inserts-take-constructed-values}}
m-unit-work-035: {typed: {unreachable: joins-pass-the-context}, wire: {unreachable: joins-pass-the-context}}
";
    let registry = sampled_of_each_difference();
    assert_eq!(registry.partition(&claimed).as_deref(), Ok(rendered));
    claimed.reverse();
    assert_eq!(registry.partition(&claimed).as_deref(), Ok(rendered));
}

#[test]
fn a_partition_is_refused_a_pair_placed_twice_or_of_no_claimed_case() {
    let claimed = [
        "m-concurrency-046",
        "m-pk-gen-004",
        "m-snapshot-read-011",
        "m-unit-work-035",
    ];
    let refused =
        |registry: CaseRegistry, claimed: &[&str]| registry.partition(&cases(claimed)).err();
    let joins = RecordedDifference::JoinsPassTheContext;
    assert_eq!(refused(sampled(), &claimed), None);
    assert_eq!(
        refused(
            sampled().unreachable_typed(joins, &["m-concurrency-046"]),
            &claimed
        ),
        Some("typed::m-concurrency-046 is registered twice".to_owned())
    );
    for (left_out, stale) in [
        ("m-concurrency-046", "typed::m-concurrency-046"),
        ("m-unit-work-035", "typed::m-unit-work-035"),
        ("m-snapshot-read-011", "typed::m-snapshot-read-011"),
    ] {
        let kept: Vec<_> = claimed.into_iter().filter(|id| *id != left_out).collect();
        let refusal = format!("{stale} is registered, and its case unclaimed");
        assert_eq!(refused(sampled(), &kept), Some(refusal));
    }
    assert_eq!(
        refused(
            sampled().unreachable_typed(joins, &["m-snapshot-read-999"]),
            &claimed
        ),
        Some("typed::m-snapshot-read-999 is registered, and its case unclaimed".to_owned())
    );
}

#[test]
fn a_case_no_claimed_dialect_states_is_outside_the_claim() {
    let claim = Claim::load(&root()).unwrap();
    let (stated, _checkout) = altered("m-unit-work-036", str::to_owned);
    let (elsewhere, _checkout) = altered("m-unit-work-036", |text| {
        let text = once(text, "    postgres: committed\n", "");
        once(&text, "    postgres: 2\n", "")
    });
    let (everywhere, _checkout) = altered("m-unit-work-036", |text| {
        let outcomes = "  outcome:\n    postgres: committed\n    mariadb: connection-refused\n";
        let calls = "  databaseCalls:\n    postgres: 2\n    mariadb: 0\n";
        let text = once(text, outcomes, "  outcome: committed\n");
        once(&text, calls, "  databaseCalls: 2\n")
    });
    assert_eq!(claim.excludes(&stated), None);
    assert_eq!(claim.excludes(&everywhere), None);
    let mariadb = Exclusion::Dialects(vec!["mariadb".to_owned()]);
    assert_eq!(claim.excludes(&elsewhere), Some(mariadb));
}

/// The suite's committed partition, beneath the repository root.
const PARTITION: &str = "languages/rust/api-conformance-partition.yaml";

#[test]
fn the_committed_partition_is_the_one_the_registry_renders() {
    let root = root();
    let committed = root.join(PARTITION);
    let claimed = claimed_cases(&root).unwrap();
    let rendered = case_registry().partition(&claimed).unwrap();
    if fs::read_to_string(&committed).is_ok_and(|held| held == rendered) {
        return;
    }
    let target = root.join("languages/rust/target");
    let replacement = target.join(committed.file_name().unwrap());
    fs::create_dir_all(&target).unwrap();
    fs::write(&replacement, rendered).unwrap();
    panic!(
        "{PARTITION} is not the partition the suite registers. Read the difference, then \
         accept it with: cp {} {}",
        replacement.display(),
        committed.display()
    );
}

/// Reads the committed file as a document and not as the registry renders it, and
/// the tests as the harness lists them.
#[test]
fn the_committed_partition_exercises_what_the_harness_runs_of_each_claimed_case() {
    let root = root();
    let committed = fs::read_to_string(root.join(PARTITION)).unwrap();
    let JsonValue::Mapping(committed) = parse_yaml(&committed).unwrap() else {
        panic!("the partition is a mapping");
    };
    let claimed = claimed_cases(&root).unwrap();
    let claimed: BTreeSet<_> = claimed.iter().map(|case| case.id().unwrap()).collect();
    let placed: BTreeSet<_> = committed.iter().map(|(id, _)| id).collect();
    assert_eq!(placed, claimed);

    let exercised = committed.iter().flat_map(|(id, forms)| {
        let JsonValue::Mapping(forms) = forms else {
            panic!("{id} places its forms");
        };
        let run = JsonValue::String("exercised".to_owned());
        let exercised = forms
            .iter()
            .filter(move |(_, placement)| **placement == run);
        exercised.map(move |(form, _)| format!("{form}::{id}: test"))
    });
    let exercised: BTreeSet<_> = exercised.collect();
    let arguments = ["--list", "--format", "terse"];
    let (_, listed) = harness(&case_registry(), "suite", &arguments);
    let listed: BTreeSet<_> = listed.lines().map(str::to_owned).collect();
    assert_eq!(exercised, listed);
}

#[test]
fn a_pair_is_left_out_only_for_a_difference_the_binding_records() {
    let page = fs::read_to_string(root().join("languages/rust/spec/rust.md")).unwrap();
    let manifest = page.split("```language-binding\n").nth(1).unwrap();
    let manifest = manifest.split("```").next().unwrap();
    let manifest: serde_json::Value = serde_json::from_str(manifest).unwrap();
    let recorded = manifest["differences"].as_object().unwrap().keys();
    let recorded: BTreeSet<_> = recorded.map(String::as_str).collect();
    let registry = case_registry();
    let stated = registry
        .pairs()
        .unwrap()
        .filter_map(|pair| match pair.placement {
            Placement::Unreachable(_, difference) => Some(difference.id()),
            Placement::Typed { .. } | Placement::Wire => None,
        });
    assert_eq!(stated.collect::<BTreeSet<_>>(), recorded);
}

/// A case the registry places nowhere in the Typed form is covered there
/// without a run, so what the case states is held to what Typed calls can.
#[test]
fn a_case_is_left_out_of_the_typed_form_only_and_always_for_a_difference_it_meets() {
    let cases = claimed_cases(&root()).unwrap();
    let answers = Answers::read();
    let mut reasons = BTreeSet::new();
    for case in &cases {
        let id = case.id().unwrap();
        let [typed, wire] = answers.of(id);
        if [typed, wire]
            .iter()
            .all(|answer| matches!(answer, Some(Answer::LeftOut(_))))
        {
            continue;
        }
        let met = case.met_in_typed();
        let met = met.unwrap_or_else(|unread| panic!("{id}: {unread}"));
        if let Some(Answer::LeftOut(difference)) = typed {
            assert!(met.contains(&difference), "{id}: {met:?}");
            reasons.insert(difference);
        } else {
            assert_eq!(met, BTreeSet::new(), "{id} is not left out");
        }
    }
    assert_eq!(reasons.len(), 7, "{reasons:?}");
}

/// No registered case reads or writes through these, so a run of one would never
/// tell that they drifted.
#[test]
fn the_structs_only_a_refused_call_names_mirror_their_models() {
    let mirrors: [(&str, registry::Mirror); 2] = [
        ("m-value-object-039", contact::model),
        ("m-value-object-044", shipment::model),
    ];
    for (id, mirror) in mirrors {
        let case = Case::identified(&root(), id).unwrap();
        case.mirrored_by(mirror().unwrap()).unwrap();
    }
}

/// Two entities share the local name `m-predicate-048` states bare. The filter it
/// means compiles, and states the name of `m-predicate-051`.
#[test]
fn a_token_names_its_entity_where_a_bare_name_is_ambiguous() {
    let checked = |id: &str| {
        let labelled = || SharedVariant::filter(|v| v.archive_label.eq("A-1"));
        let case = Case::identified(&root(), id).unwrap();
        let case = case.mirrored_by(shared_local_name::model().unwrap());
        let calls = ApiCalls::typed().read(labelled).into();
        let checked = case.unwrap().check_calls(&calls);
        checked.map_err(|refusal| refusal.to_string())
    };
    assert_eq!(checked("m-predicate-051"), Ok(()));
    let drift = checked("m-predicate-048").unwrap_err();
    assert!(
        drift.contains("archive.SharedVariant.archiveLabel"),
        "{drift}"
    );
}

/// `m-value-object-074` states a zero with a sign, which no field can hold.
#[test]
fn a_zero_with_a_sign_is_no_numeric() {
    let refusal = "-0.00".parse::<Numeric>().unwrap_err();
    assert_eq!(
        refusal.to_string(),
        "`-0.00` is no Numeric: a zero has no sign"
    );
}

/// The structs of one model mirror no other, its document-layout twin of the
/// same members included.
#[test]
fn a_model_s_structs_do_not_mirror_its_twin_of_another_layout() {
    type Twins = (&'static str, &'static str, registry::Mirror);
    let twins: [Twins; 3] = [
        (
            "m-storage-layout-037",
            "m-storage-layout-038",
            scalar_collections::model,
        ),
        (
            "m-unit-work-045",
            "m-unit-work-046",
            buffered_sequence::model,
        ),
        (
            "m-unit-work-078",
            "m-unit-work-079",
            unchanged_milestone::model,
        ),
    ];
    for (mirrored, twin, mirror) in twins {
        let held = |id: &str| {
            let case = Case::identified(&root(), id).unwrap();
            let held = case.mirrored_by(mirror().unwrap());
            held.err()
        };
        assert_eq!(held(mirrored), None, "{mirrored}");
        let refusal = held(twin).unwrap();
        assert!(
            refusal.starts_with("the structs do not mirror"),
            "{twin}: {refusal}"
        );
    }
}

/// Each pair of queries selects the same rows of the case's data.
#[test]
fn a_query_selecting_the_rows_of_the_one_stated_is_not_it() {
    let differs = |id: &str, mirror: registry::Mirror, stated: TypedCalls, other: TypedCalls| {
        let case = Case::identified(&root(), id).unwrap();
        let case = case.mirrored_by(mirror().unwrap()).unwrap();
        case.check_calls(&stated.into()).unwrap();
        let drift = case.check_calls(&other.into()).unwrap_err().to_string();
        assert!(drift.starts_with("the typed query is"), "{id}: {drift}");
    };
    let read = || ApiCalls::typed();
    differs(
        "m-predicate-021",
        orders::model,
        read().read(|| Order::filter(|o| o.qty.lt(10).or(o.qty.gt(25)))),
        read().read(|| Order::filter(|o| o.qty.between(10, 25).not())),
    );
    differs(
        "m-predicate-130",
        orders::model,
        read().read(|| Order::filter(|o| o.sku.is_in(Vec::<String>::new()).not())),
        read().read(|| Order::filter(|o| o.sku.is_not_null())),
    );
    differs(
        "m-predicate-105",
        predicate_traversal::model,
        read().read(|| {
            Parking::filter(|p| {
                p.vehicle()
                    .exists_where(|v| v.is_a_where::<Car>(|c| c.seats.gt(2)))
            })
        }),
        read().read(|| Parking::filter(|p| p.vehicle().is_a_where::<Car>(|c| c.seats.gt(2)))),
    );
    differs(
        "m-inheritance-011",
        animal::model,
        read().read(Pet::all),
        read().read(|| Pet::filter(|p| p.is_a::<Dog>().or(p.is_a::<Cat>()))),
    );
}
