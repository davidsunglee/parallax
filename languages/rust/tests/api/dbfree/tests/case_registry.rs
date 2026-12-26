//! The registry of the suite's cases: which tests its harness makes, how a
//! runner selects them, and what fails one.

#[path = "../../cases/registry.rs"]
mod registry;

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use libtest_mimic::{Arguments, Conclusion, Failed};
use parallax::prelude::*;
use parallax::{BuildError, Numeric};
use parallax_case_runner::api_calls::{ApiCalls, Form, TypedCalls};
use parallax_case_runner::case::Case;

use registry::models::account::{self, Account};
use registry::models::orders::{self, Order};
use registry::{CaseRegistry, Pair, Placement, RecordedDifference, case_registry};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../..")
        .canonicalize()
        .unwrap()
}

#[test]
fn every_read_scenario_and_edit_only_the_suite_can_run_is_answered_once_in_each_form() {
    let registry = case_registry();
    let pairs: Vec<_> = registry.pairs().unwrap().collect();
    let cases = Case::all(&root()).unwrap();
    let unreachable = [
        "m-edit-001",
        "m-edit-002",
        "m-edit-003",
        "m-edit-004",
        "m-edit-007",
        "m-edit-008",
        "m-edit-012",
        "m-unit-work-018",
        "m-unit-work-019",
    ];
    for shape in ["read", "scenario", "edit"] {
        let cases = cases
            .iter()
            .filter(|case| case.shape == shape && case.on_api_lane());
        let mut stated = 0;
        for case in cases {
            stated += 1;
            let answered = |form| {
                let answers = pairs
                    .iter()
                    .filter(|pair| pair.form() == form && Some(pair.case) == case.id());
                answers
                    .map(|pair| !matches!(pair.placement, Placement::Unreachable(..)))
                    .collect::<Vec<_>>()
            };
            let run = case.id().is_some_and(|id| !unreachable.contains(&id));
            let answers = (answered(Form::Typed), answered(Form::Wire));
            assert_eq!(answers, (vec![run], vec![run]), "{}", case.reference);
        }
        assert!(stated > 0, "the corpus states a {shape} on the lane");
    }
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
