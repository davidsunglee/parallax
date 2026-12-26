//! Rejected cases through the adapter. Every rejected case the adapter's claim
//! selects is answered by `run` with exactly its refusal, and every unclaimed
//! case is unsupported. Every model rejection of the slice whose modules are formation's
//! owners and frontends is graded with the same diagnosis, claimed or not.

#[path = "../../claim.rs"]
mod claim;

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use parallax_case_runner::case::Case as RunnerCase;
use parallax_case_runner::observations::Observations;
use parallax_conformance::{Adapter, Envelope};
use parallax_descriptor::{DescriptorError, LoadError};
use parallax_yaml_json::{JsonValue, Mapping};

/// The modules through which a case's model reaches formation's owners: the
/// formation contract itself, and the descriptor door it enters by.
const FRONTENDS: [&str; 2] = ["m-model-formation", "m-descriptor"];

const PROFILE: &str = "pg-full";

/// The cases whose inline model breaks a family shape the schema itself
/// refuses, which strict ingestion reports as a schema error and the family
/// diagnosis answers with the case's rule.
const SCHEMA_REFUSED_FAMILY_SHAPES: [&str; 7] = [
    "m-inheritance-024-rejected-abstract-root-with-table.yaml",
    "m-inheritance-025-rejected-strategy-redeclared.yaml",
    "m-inheritance-029-rejected-abstract-subtype-with-table.yaml",
    "m-inheritance-030-rejected-tpcs-root-tag.yaml",
    "m-inheritance-175-rejected-tph-root-without-table.yaml",
    "m-inheritance-177-rejected-tpcs-abstract-subtype-with-table.yaml",
    "m-inheritance-192-descendant-repeats-default-persistence.yaml",
];

/// The storage-layout cases whose models need value objects.
const VALUE_OBJECT_STORAGE_CASES: [&str; 2] = [
    "m-storage-layout-001-rejected-standalone-attribute-value-object-column-collision.yaml",
    "m-storage-layout-002-rejected-tpcs-inherited-column-collision.yaml",
];

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../..")
}

fn adapter() -> Adapter {
    Adapter::load(root()).unwrap()
}

/// The capabilities the adapter describes.
fn capabilities(adapter: &Adapter) -> Mapping {
    mapping(&claim::capabilities(adapter), "capabilities").clone()
}

/// The slice tags the described claim includes.
fn slices(capabilities: &Mapping) -> Vec<&str> {
    texts(
        mapping(capabilities.get("caseTags").unwrap(), "caseTags"),
        "include",
    )
}

fn json(envelope: &Envelope) -> Mapping {
    match parallax_yaml_json::parse_json(&envelope.to_json()).unwrap() {
        JsonValue::Mapping(envelope) => envelope,
        other => panic!("an envelope is an object, found {other:?}"),
    }
}

fn mapping<'a>(value: &'a JsonValue, what: &str) -> &'a Mapping {
    match value {
        JsonValue::Mapping(mapping) => mapping,
        other => panic!("{what} is a mapping, found {other:?}"),
    }
}

fn text<'a>(mapping: &'a Mapping, key: &str) -> Option<&'a str> {
    match mapping.get(key) {
        Some(JsonValue::String(text)) => Some(text),
        _ => None,
    }
}

fn texts<'a>(mapping: &'a Mapping, key: &str) -> Vec<&'a str> {
    match mapping.get(key) {
        Some(JsonValue::Sequence(items)) => items
            .iter()
            .filter_map(|item| match item {
                JsonValue::String(text) => Some(text.as_str()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// One corpus case file.
struct Case {
    name: String,
    /// The path relative to the repository root, as an envelope echoes it.
    reference: String,
    path: PathBuf,
    value: Mapping,
}

impl Case {
    fn tags(&self) -> Vec<&str> {
        texts(&self.value, "tags")
    }

    fn modules(&self) -> impl Iterator<Item = &str> {
        self.tags()
            .into_iter()
            .filter(|tag| claim::names_a_module(tag))
    }

    fn model(&self) -> Option<&JsonValue> {
        mapping(self.value.get("when")?, "when").get("model")
    }

    /// How `observations` differ from the refusal the case states, if they do.
    fn disagreement(&self, observations: &Observations) -> Option<String> {
        let case = RunnerCase::read(&root().canonicalize().unwrap(), &self.path).unwrap();
        case.grade(observations)
            .err()
            .map(|found| found.to_string())
    }

    fn is_rejected_model(&self) -> bool {
        text(&self.value, "shape") == Some("rejected") && self.model().is_some()
    }
}

/// What a run reports of an input `refusal` refused ahead of any statement.
fn reported((key, refusal): (&str, JsonValue)) -> Observations {
    let observed = [
        (key.to_owned(), refusal),
        ("databaseCalls".to_owned(), JsonValue::Integer(0.into())),
    ];
    let envelope = [
        ("emissions".to_owned(), JsonValue::Sequence(Vec::new())),
        (
            "observations".to_owned(),
            JsonValue::Mapping(Mapping::from_entries(observed).unwrap()),
        ),
    ];
    Observations::read(&JsonValue::Mapping(
        Mapping::from_entries(envelope).unwrap(),
    ))
    .unwrap()
}

/// Every case under `core/compatibility/cases/`.
fn corpus() -> Vec<Case> {
    let root = root();
    claim::cases(&root)
        .into_iter()
        .map(|path| {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            let reference = path
                .strip_prefix(&root)
                .unwrap()
                .components()
                .map(|component| component.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            let value = match parallax_yaml_json::parse_yaml(&fs::read_to_string(&path).unwrap()) {
                Ok(JsonValue::Mapping(value)) => value,
                other => panic!("{name}: {other:?}"),
            };
            Case {
                name,
                reference,
                path,
                value,
            }
        })
        .collect()
}

/// The owners of the authoritative formation manifest, from the first column
/// of its table in `core/spec/m-model-formation.md`.
fn formation_owners() -> BTreeSet<String> {
    let page = fs::read_to_string(root().join("core/spec/m-model-formation.md")).unwrap();
    let owners: BTreeSet<String> = page
        .lines()
        .map(str::trim)
        .skip_while(|line| !line.starts_with("## Authoritative formation manifest"))
        .skip_while(|line| !line.starts_with("| Owner |"))
        .skip(2)
        .take_while(|line| line.starts_with('|'))
        .filter_map(|row| row.split('|').nth(1))
        .map(|owner| owner.trim().trim_matches('`').to_owned())
        .collect();
    assert!(owners.contains("m-metamodel"), "{owners:?}");
    owners
}

/// The slice's model rejections whose every module is a formation owner or
/// frontend, selected without reading the refusal they expect.
fn formation_cases<'c>(corpus: &'c [Case], slices: &[&str]) -> Vec<&'c Case> {
    let owners = formation_owners();
    corpus
        .iter()
        .filter(|case| case.tags().iter().any(|tag| slices.contains(tag)))
        .filter(|case| case.is_rejected_model())
        .filter(|case| {
            case.modules()
                .all(|module| owners.contains(module) || FRONTENDS.contains(&module))
        })
        .collect()
}

/// Whether the described claim selects `case` for `command` in `dialect`.
fn claims(capabilities: &Mapping, command: &str, dialect: &str, case: &Case) -> bool {
    claim::claims(
        &JsonValue::Mapping(capabilities.clone()),
        command,
        dialect,
        &JsonValue::Mapping(case.value.clone()),
    )
}

/// The mismatch between the adapter's `run` and the case, if any.
fn run_mismatch(adapter: &Adapter, case: &Case) -> Option<String> {
    let run = adapter.run(&case.path, PROFILE).unwrap();
    let envelope = json(&run);
    let matches = run.exit_code() == 0
        && text(&envelope, "status") == Some("ok")
        && text(&envelope, "case") == Some(&case.reference)
        && text(&envelope, "profile") == Some(PROFILE)
        && Observations::read(&JsonValue::Mapping(envelope.clone()))
            .is_ok_and(|observations| case.disagreement(&observations).is_none());
    (!matches).then(|| run.to_json())
}

#[test]
fn every_claimed_rejected_case_is_answered_by_run_and_every_unclaimed_case_is_unsupported() {
    let adapter = adapter();
    let corpus = corpus();
    let capabilities = capabilities(&adapter);
    let (claimed, unclaimed): (Vec<&Case>, Vec<&Case>) = corpus
        .iter()
        .partition(|case| claims(&capabilities, "run", "postgres", case));

    let rejected = |case: &&&Case| text(&case.value, "shape") == Some("rejected");
    let failures: Vec<String> = claimed
        .iter()
        .filter(rejected)
        .filter_map(|case| run_mismatch(&adapter, case).map(|run| format!("{}: {run}", case.name)))
        .chain(unclaimed.iter().filter_map(|case| {
            let run = adapter.run(&case.path, PROFILE).unwrap();
            (run.exit_code() != 10).then(|| format!("{}: {}", case.name, run.to_json()))
        }))
        .collect();
    assert!(failures.is_empty(), "{}", failures.join("\n"));

    assert!(!claimed.is_empty(), "the claim selects a case");
    let owners = formation_owners();
    let ownerless: Vec<&str> = claimed
        .iter()
        .filter(|case| case.is_rejected_model())
        .filter(|case| !case.modules().any(|module| owners.contains(module)))
        .map(|case| case.name.as_str())
        .collect();
    assert!(
        ownerless.is_empty(),
        "every claimed rejected model names a formation owner: {ownerless:?}"
    );
    assert!(
        unclaimed.iter().any(|case| rejected(&case)),
        "a rejected case outside the claim is answered unsupported"
    );
}

#[test]
fn every_formation_case_is_refused_with_exactly_its_diagnosis() {
    let capabilities = capabilities(&adapter());
    let corpus = corpus();
    let judged = formation_cases(&corpus, &slices(&capabilities));
    let failures: Vec<String> = judged
        .iter()
        .filter_map(|case| {
            match parallax_conformance::rejected_model(case.model().unwrap()) {
                Ok(refusal) => case.disagreement(&reported(refusal)),
                Err(message) => Some(message),
            }
            .map(|found| format!("{}: {found}", case.name))
        })
        .collect();
    assert!(
        failures.is_empty(),
        "{} of {} cases failed:\n{}",
        failures.len(),
        judged.len(),
        failures.join("\n")
    );
    for module in [
        "m-metamodel",
        "m-pk-gen",
        "m-inheritance",
        "m-relationship",
        "m-storage-layout",
    ] {
        assert!(
            judged.iter().any(|case| case.name.starts_with(module)),
            "the sweep graded a {module} case"
        );
    }
    for name in SCHEMA_REFUSED_FAMILY_SHAPES
        .iter()
        .chain(&VALUE_OBJECT_STORAGE_CASES)
    {
        assert!(
            judged.iter().any(|case| case.name == *name),
            "the sweep graded {name}"
        );
    }
}

#[test]
fn a_diagnosis_missing_any_issue_its_case_states_disagrees() {
    let corpus = corpus();
    let name = "m-relationship-017-mutual-reverses-report-both-declarations.yaml";
    let case = corpus.iter().find(|case| case.name == name).unwrap();
    let diagnosed = parallax_conformance::rejected_model(case.model().unwrap()).unwrap();
    assert_eq!(case.disagreement(&reported(diagnosed.clone())), None);
    let (key, JsonValue::Sequence(issues)) = diagnosed else {
        panic!("the case states several issues");
    };
    assert_eq!(issues.len(), 2);
    for missing in 0..issues.len() {
        let mut held = issues.clone();
        held.remove(missing);
        let found = case.disagreement(&reported((key, JsonValue::Sequence(held))));
        let found = found.unwrap();
        assert!(found.starts_with("rejectedIssues"), "{found}");
    }
}

#[test]
fn strict_ingestion_refuses_each_schema_refused_family_shape_by_the_schema() {
    let corpus = corpus();
    let shapes: Vec<(&str, Option<LoadError>)> = corpus
        .iter()
        .filter(|case| SCHEMA_REFUSED_FAMILY_SHAPES.contains(&case.name.as_str()))
        .map(|case| {
            let text = parallax_yaml_json::to_json(case.model().unwrap()).unwrap();
            (
                case.name.as_str(),
                parallax_descriptor::from_json(&text).err(),
            )
        })
        .collect();
    assert_eq!(shapes.len(), SCHEMA_REFUSED_FAMILY_SHAPES.len());
    let not_schema_errors: Vec<&str> = shapes
        .iter()
        .filter(|(_, error)| {
            !matches!(
                error,
                Some(LoadError::Descriptor(DescriptorError::Schema(_)))
            )
        })
        .map(|(name, _)| *name)
        .collect();
    assert!(
        not_schema_errors.is_empty(),
        "strict ingestion did not refuse these by the schema: {not_schema_errors:?}"
    );
}
