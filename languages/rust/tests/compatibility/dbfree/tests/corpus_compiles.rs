//! The claimed corpus compiled through the in-process adapter, which
//! executes nothing: every case the described claim selects is answered,
//! and every compile-eligible one emits its goldens under the pointers of
//! the steps that author them, and reports their count as its Database
//! Calls. A case that is run-only by its shape or its declaration is answered
//! `run-only`, and any other on the `api-conformance` lane is refused, naming
//! the lane.

#[path = "../../claim.rs"]
mod claim;
#[path = "../../goldens.rs"]
mod goldens;

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use goldens::{Read, emitted, get, root, stated, text};
use parallax_case_runner::grade::canonical;
use parallax_conformance::Adapter;
use parallax_yaml_json::{Integer, JsonValue, Mapping, parse_json, parse_yaml};

/// `statements` with each one's binds as a comparison reads them, a
/// document-valued bind by its members and a float by its number
/// (`m-case-format`).
fn compared(statements: Vec<Read>) -> Vec<Read> {
    statements
        .into_iter()
        .map(|(pointer, purpose, sql, binds)| (pointer, purpose, sql, canonical(&binds)))
        .collect()
}

fn disagreement(case: &JsonValue, envelope: &JsonValue) -> Option<String> {
    let then = get(case, "then")
        .cloned()
        .unwrap_or(JsonValue::Mapping(Mapping::default()));
    let emitted = compared(emitted(envelope));
    let stated = compared(stated(case, &then));
    let calls = JsonValue::Integer(Integer::from(i64::try_from(emitted.len()).unwrap()));
    if emitted != stated {
        Some(format!("emitted {emitted:?}, stated {stated:?}"))
    } else if get(envelope, "databaseCalls") != Some(&calls) {
        Some(format!(
            "databaseCalls {:?}",
            get(envelope, "databaseCalls")
        ))
    } else {
        None
    }
}

#[test]
fn every_claimed_case_compiles_to_its_goldens() {
    let root = root();
    let adapter = Adapter::load(&root).unwrap();
    let capabilities = claim::capabilities(&adapter);
    let mut answered = BTreeSet::new();
    let failures: Vec<String> = claim::cases(&root)
        .iter()
        .filter_map(|path| {
            let case = parse_yaml(&fs::read_to_string(path).unwrap()).unwrap();
            claim::claims(&capabilities, "compile", "postgres", &case).then_some((path, case))
        })
        .filter_map(|(path, case)| {
            let result = adapter.compile(path, "postgres").unwrap();
            let envelope = parse_json(&result.to_json()).unwrap();
            let name = path.file_stem().unwrap().to_string_lossy().into_owned();
            let shape = text(get(&case, "shape"));
            let run_only = matches!(shape, "rejected" | "evolution")
                || get(&case, "compileEligibility")
                    .is_some_and(|eligibility| text(get(eligibility, "mode")) == "run-only");
            let on_api_lane = text(get(&case, "lane")) == "api-conformance";
            let status = text(get(&envelope, "status"));
            answered.insert((status.to_owned(), on_api_lane));
            match (status, on_api_lane, run_only) {
                ("error", true, false)
                    if result.exit_code() == 1
                        && goldens::dispatched(&envelope, "compile", "api-conformance") =>
                {
                    None
                }
                ("run-only", _, true) => {
                    let diagnostics = goldens::sequence(get(&envelope, "diagnostics"));
                    let valid = result.exit_code() == 11
                        && text(get(&envelope, "caseShape")) == shape
                        && text(get(&envelope, "dialect")) == "postgres"
                        && path.strip_prefix(&root).unwrap()
                            == Path::new(text(get(&envelope, "case")))
                        && diagnostics
                            .first()
                            .is_some_and(|d| text(get(d, "code")) == "compile-run-only");
                    (!valid).then(|| format!("{name}: {}", result.to_json()))
                }
                ("ok", false, false) => {
                    disagreement(&case, &envelope).map(|found| format!("{name}: {found}"))
                }
                (status, ..) => Some(format!(
                    "{name}: {status} {:?}",
                    get(&envelope, "diagnostics")
                )),
            }
        })
        .collect();
    assert!(
        failures.is_empty(),
        "{} cases disagree:\n{}",
        failures.len(),
        failures.join("\n")
    );
    let answers = [
        ("error", true),
        ("ok", false),
        ("run-only", false),
        ("run-only", true),
    ];
    let answers = answers.map(|(status, on_api_lane)| (status.to_owned(), on_api_lane));
    assert_eq!(answered, BTreeSet::from(answers));
}

#[test]
fn a_dml_emission_omits_purpose() {
    let dml = |fields: &str| emitted(&parse_yaml(&format!("emissions: [{fields}]")).unwrap());
    let missing = dml("{}");
    assert_ne!(missing, dml("{purpose: null}"));
    assert_ne!(missing, dml("{purpose: ''}"));
}

#[test]
fn an_unrelated_failure_cannot_stand_in_for_dispatch() {
    let error = parse_yaml("command: compile\nstatus: error\ndiagnostics: [{code: compile-failed, message: invalid query}]").unwrap();
    assert!(!goldens::dispatched(&error, "compile", "api-conformance"));
}
