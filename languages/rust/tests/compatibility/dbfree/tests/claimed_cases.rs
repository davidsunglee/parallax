//! The runner's selection of the claimed cases against the one the sweeps make
//! from what the adapter describes, and the shards the run sweep splits it into.

#[path = "../../claim.rs"]
mod claim;
#[path = "../../shards.rs"]
mod shards;

use std::fs;
use std::path::{Path, PathBuf};

use parallax_case_runner::claim::claimed_cases;
use parallax_conformance::Adapter;
use parallax_yaml_json::parse_yaml;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../..")
        .canonicalize()
        .unwrap()
}

/// The cases the described claim selects to run.
fn described_cases(root: &Path) -> Vec<PathBuf> {
    let capabilities = claim::capabilities(&Adapter::load(root).unwrap());
    claim::cases(root)
        .into_iter()
        .filter(|path| {
            let case = parse_yaml(&fs::read_to_string(path).unwrap()).unwrap();
            claim::claims(&capabilities, "run", "postgres", &case)
        })
        .collect()
}

macro_rules! listed {
    ($($shard:ident: [$($prefix:literal),+ $(,)?],)+) => {
        [$((stringify!($shard), [$($prefix),+].as_slice())),+]
    };
}

/// Each of `names` that no shard or more than one of `shards` holds, with the
/// shards that do.
fn misplaced(shards: &[(&str, &[&str])], names: &[String]) -> Vec<String> {
    names
        .iter()
        .filter_map(|name| {
            let holding: Vec<&str> = shards
                .iter()
                .filter(|(_, prefixes)| prefixes.iter().any(|prefix| name.starts_with(prefix)))
                .map(|(shard, _)| *shard)
                .collect();
            (holding.len() != 1).then(|| format!("{name}: {holding:?}"))
        })
        .collect()
}

#[test]
fn each_claimed_case_falls_in_exactly_one_shard() {
    let names: Vec<String> = described_cases(&root())
        .iter()
        .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_ne!(names, Vec::<String>::new());
    assert_eq!(
        misplaced(&shards::with_shards!(listed), &names),
        Vec::<String>::new()
    );
}

#[test]
fn a_case_in_no_shard_or_in_two_is_misplaced() {
    let shards: [(&str, &[&str]); 2] = [("reads", &["m-read-"]), ("early", &["m-read-0", "m-a-"])];
    let names = [
        "m-a-001.yaml",
        "m-b-001.yaml",
        "m-read-001.yaml",
        "m-read-100.yaml",
    ];
    assert_eq!(
        misplaced(&shards, &names.map(str::to_owned)),
        ["m-b-001.yaml: []", r#"m-read-001.yaml: ["reads", "early"]"#,]
    );
}

#[test]
fn the_runner_selects_exactly_the_cases_the_described_claim_does() {
    let root = root();
    let described: Vec<String> = described_cases(&root)
        .into_iter()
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

#[test]
fn a_case_only_another_dialect_states_is_selected_by_neither() {
    let root = root();
    let capabilities = claim::capabilities(&Adapter::load(&root).unwrap());
    let claimed = claimed_cases(&root).unwrap();
    let case = claimed
        .iter()
        .find(|case| case.id() == Some("m-unit-work-036"));
    let text = fs::read_to_string(root.join(&case.unwrap().reference)).unwrap();
    let stated = |text: &str| {
        let case = parse_yaml(text).unwrap();
        claim::claims(&capabilities, "run", "postgres", &case)
    };
    assert!(stated(&text));
    assert!(!stated(&text.replace("    postgres: ", "    sqlite: ")));
}
