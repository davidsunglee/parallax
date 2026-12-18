//! The claimed corpus compiled through the in-process adapter, which
//! executes nothing: every case the described claim selects is answered,
//! and every compile-eligible one emits its goldens under the pointers of
//! the steps that author them, and reports their count as its Database
//! Calls. A run-only case is answered `run-only`, and a case on the
//! `api-conformance` lane is checked for dispatch alone.

#[path = "../../claim.rs"]
mod claim;
#[expect(dead_code, reason = "the compile sweep grades no refusal")]
#[path = "../../comparison.rs"]
mod comparison;
#[path = "../../goldens.rs"]
mod goldens;

use std::fs;

use comparison::canonical;
use goldens::{Read, emitted, get, root, stated, text};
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
    let mut compiled = 0;
    let mut rejected = 0;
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
            match (text(get(&envelope, "status")), on_api_lane, run_only) {
                ("error", true, _)
                    if goldens::dispatched(&envelope, "compile", "api-conformance") =>
                {
                    None
                }
                ("run-only", false, true) => {
                    rejected += usize::from(shape == "rejected");
                    let diagnostics = goldens::sequence(get(&envelope, "diagnostics"));
                    let valid = result.exit_code() == 11
                        && text(get(&envelope, "caseShape")) == shape
                        && text(get(&envelope, "dialect")) == "postgres"
                        && path.strip_prefix(&root).unwrap()
                            == std::path::Path::new(text(get(&envelope, "case")))
                        && diagnostics
                            .first()
                            .is_some_and(|d| text(get(d, "code")) == "compile-run-only");
                    (!valid).then(|| format!("{name}: {}", result.to_json()))
                }
                ("ok", false, false) => {
                    compiled += 1;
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
    assert!(rejected > 0, "the claim selects a rejected case");
    assert!(compiled > 0, "the claim selects a compile-eligible case");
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
