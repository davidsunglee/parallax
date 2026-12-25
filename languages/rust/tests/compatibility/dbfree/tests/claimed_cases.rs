//! The runner's selection of the claimed cases against the one the sweeps make
//! from what the adapter describes.

#[path = "../../claim.rs"]
mod claim;

use std::fs;
use std::path::Path;

use parallax_case_runner::claim::claimed_cases;
use parallax_conformance::Adapter;
use parallax_yaml_json::parse_yaml;

#[test]
fn the_runner_selects_exactly_the_cases_the_described_claim_does() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../..")
        .canonicalize()
        .unwrap();
    let capabilities = claim::capabilities(&Adapter::load(&root).unwrap());
    let described: Vec<String> = claim::cases(&root)
        .into_iter()
        .filter(|path| {
            let case = parse_yaml(&fs::read_to_string(path).unwrap()).unwrap();
            claim::claims(&capabilities, "run", "postgres", &case)
        })
        .map(|path| path.strip_prefix(&root).unwrap().display().to_string())
        .collect();
    let selected: Vec<String> = claimed_cases(&root)
        .unwrap()
        .into_iter()
        .map(|case| case.reference)
        .collect();
    assert_ne!(selected, Vec::<String>::new());
    assert_eq!(selected, described);
}
