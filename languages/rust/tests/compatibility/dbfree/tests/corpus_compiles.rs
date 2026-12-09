//! The claimed corpus compiled through the in-process adapter, which
//! executes nothing: every case the described claim selects is answered,
//! and every compile-eligible one emits its goldens under the pointers of
//! the steps that author them, and reports their count as its Database
//! Calls. A run-only case is answered `run-only`, and a case on the
//! `api-conformance` lane `error`, since the API suite grades it.

#[path = "../../claim.rs"]
mod claim;
#[path = "../../goldens.rs"]
mod goldens;

use std::fs;

use goldens::{cases, emitted, get, root, stated, text};
use parallax_conformance::Adapter;
use parallax_yaml_json::{Integer, JsonValue, Mapping, parse_json, parse_yaml};

fn disagreement(case: &JsonValue, envelope: &JsonValue) -> Option<String> {
    let then = get(case, "then")
        .cloned()
        .unwrap_or(JsonValue::Mapping(Mapping::default()));
    let emitted = emitted(envelope);
    let stated = stated(case, &then);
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
    let failures: Vec<String> = cases(&root)
        .iter()
        .filter_map(|path| {
            let case = parse_yaml(&fs::read_to_string(path).unwrap()).unwrap();
            claim::claims(&capabilities, "compile", "postgres", &case).then_some((path, case))
        })
        .filter_map(|(path, case)| {
            let envelope =
                parse_json(&adapter.compile(path, "postgres").unwrap().to_json()).unwrap();
            let name = path.file_stem().unwrap().to_string_lossy().into_owned();
            let run_only = text(get(&case, "shape")) == "rejected"
                || get(&case, "compileEligibility")
                    .is_some_and(|eligibility| text(get(eligibility, "mode")) == "run-only");
            let on_api_lane = text(get(&case, "lane")) == "api-conformance";
            match (text(get(&envelope, "status")), on_api_lane, run_only) {
                ("error", true, _) | ("run-only", false, true) => None,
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
    assert!(compiled > 0, "the claim selects a compile-eligible case");
}
