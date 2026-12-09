//! Rejected cases through the adapter. Every rejected case the adapter's claim
//! selects is answered by `run` with exactly its rule, and every unclaimed
//! case is unsupported. Every model rejection of the slice whose modules are formation's
//! owners and frontends is graded with the same rule function, claimed or not.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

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
const SCHEMA_REFUSED_FAMILY_SHAPES: [&str; 6] = [
    "m-inheritance-024-rejected-abstract-root-with-table.yaml",
    "m-inheritance-025-rejected-strategy-redeclared.yaml",
    "m-inheritance-029-rejected-abstract-subtype-with-table.yaml",
    "m-inheritance-030-rejected-tpcs-root-tag.yaml",
    "m-inheritance-175-rejected-tph-root-without-table.yaml",
    "m-inheritance-177-rejected-tpcs-abstract-subtype-with-table.yaml",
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
    mapping(
        json(&adapter.describe()).get("capabilities").unwrap(),
        "capabilities",
    )
    .clone()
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

/// Whether `tag` is in `m-case-format`'s reserved module grammar
/// `^m-[a-z0-9]+(-[a-z0-9]+)*$`.
fn names_a_module(tag: &str) -> bool {
    let slug_part = |part: &str| {
        !part.is_empty()
            && part
                .chars()
                .all(|character| character.is_ascii_lowercase() || character.is_ascii_digit())
    };
    tag.strip_prefix("m-")
        .is_some_and(|slug| slug.split('-').all(slug_part))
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
        self.tags().into_iter().filter(|tag| names_a_module(tag))
    }

    fn model(&self) -> Option<&Mapping> {
        let when = mapping(self.value.get("when")?, "when");
        when.get("model").map(|model| mapping(model, "the model"))
    }

    fn rule(&self) -> Option<&str> {
        text(mapping(self.value.get("then")?, "then"), "rejectedRule")
    }

    fn is_rejected_model(&self) -> bool {
        text(&self.value, "shape") == Some("rejected") && self.model().is_some()
    }
}

/// The YAML files beneath `directory`, at any depth.
fn yaml_files(directory: &Path) -> Vec<PathBuf> {
    fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .flat_map(|path| {
            if path.is_dir() {
                yaml_files(&path)
            } else if path
                .extension()
                .is_some_and(|extension| extension == "yaml")
            {
                vec![path]
            } else {
                Vec::new()
            }
        })
        .collect()
}

/// Every case under `core/compatibility/cases/`.
fn corpus() -> Vec<Case> {
    let root = root();
    let mut paths = yaml_files(&root.join("core/compatibility/cases"));
    paths.sort();
    paths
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
/// frontend, selected without reading the rule they expect.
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

/// The capability filters of `m-conformance-adapter` for `command` in
/// `dialect`, applied to `case` as the described claim states them.
fn claims(capabilities: &Mapping, command: &str, dialect: &str, case: &Case) -> bool {
    let case_tags = capabilities
        .get("caseTags")
        .map_or_default(|tags| mapping(tags, "caseTags").clone());
    let (include, exclude) = (texts(&case_tags, "include"), texts(&case_tags, "exclude"));
    let tags = case.tags();
    texts(capabilities, "commands").contains(&command)
        && texts(capabilities, "dialects").contains(&dialect)
        && text(&case.value, "shape")
            .is_some_and(|shape| texts(capabilities, "caseShapes").contains(&shape))
        && case
            .modules()
            .all(|module| texts(capabilities, "modules").contains(&module))
        && (include.is_empty() || tags.iter().any(|tag| include.contains(tag)))
        && !tags.iter().any(|tag| exclude.contains(tag))
}

/// The mismatch between the adapter's `run` and the case, if any.
fn run_mismatch(adapter: &Adapter, case: &Case) -> Option<String> {
    let run = adapter.run(&case.path, PROFILE).unwrap();
    let envelope = json(&run);
    let observations = envelope
        .get("observations")
        .map(|observations| mapping(observations, "observations"));
    let answered = (
        run.exit_code(),
        text(&envelope, "status"),
        text(&envelope, "case"),
        text(&envelope, "profile"),
        envelope.get("emissions"),
        observations.and_then(|observations| observations.get("databaseCalls")),
        observations.and_then(|observations| text(observations, "rejectedRule")),
    );
    match answered {
        (
            0,
            Some("ok"),
            Some(echoed),
            Some(PROFILE),
            Some(JsonValue::Sequence(emissions)),
            Some(JsonValue::Integer(calls)),
            Some(rule),
        ) if echoed == case.reference
            && emissions.is_empty()
            && calls.as_i64() == Some(0)
            && Some(rule) == case.rule() =>
        {
            None
        }
        _ => Some(run.to_json()),
    }
}

#[test]
fn every_claimed_rejected_case_is_answered_by_run_and_every_unclaimed_case_is_unsupported() {
    let adapter = adapter();
    let corpus = corpus();
    let capabilities = capabilities(&adapter);
    let formation: Vec<&str> = formation_cases(&corpus, &slices(&capabilities))
        .iter()
        .map(|case| case.name.as_str())
        .collect();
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
    let outside_formation: Vec<&str> = claimed
        .iter()
        .filter(|case| case.is_rejected_model())
        .map(|case| case.name.as_str())
        .filter(|name| !formation.contains(name))
        .collect();
    assert!(
        outside_formation.is_empty(),
        "every claimed rejected model is a formation case: {outside_formation:?}"
    );
    assert!(
        unclaimed
            .iter()
            .any(|case| formation.contains(&case.name.as_str())),
        "a formation case outside the claim is answered unsupported"
    );
}

#[test]
fn compile_answers_every_claimed_rejected_case_run_only() {
    let adapter = adapter();
    let capabilities = capabilities(&adapter);
    let corpus = corpus();
    let claimed: Vec<&Case> = corpus
        .iter()
        .filter(|case| claims(&capabilities, "compile", "postgres", case))
        .filter(|case| text(&case.value, "shape") == Some("rejected"))
        .collect();
    assert!(!claimed.is_empty());
    let failures: Vec<String> = claimed
        .iter()
        .filter_map(|case| {
            let compile = adapter.compile(&case.path, "postgres").unwrap();
            let envelope = json(&compile);
            let diagnostic = match envelope.get("diagnostics") {
                Some(JsonValue::Sequence(diagnostics)) => diagnostics
                    .first()
                    .and_then(|first| text(mapping(first, "a diagnostic"), "code")),
                _ => None,
            };
            let run_only = (compile.exit_code(), text(&envelope, "status"), diagnostic)
                == (11, Some("run-only"), Some("compile-run-only"))
                && text(&envelope, "caseShape") == Some("rejected");
            (!run_only).then(|| format!("{}: {}", case.name, compile.to_json()))
        })
        .collect();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn every_formation_case_is_refused_with_exactly_its_rule() {
    let capabilities = capabilities(&adapter());
    let corpus = corpus();
    let judged = formation_cases(&corpus, &slices(&capabilities));
    let failures: Vec<String> = judged
        .iter()
        .filter_map(|case| {
            let model = JsonValue::Mapping(case.model().unwrap().clone());
            match (parallax_conformance::rejected_rule(&model), case.rule()) {
                (Ok(rule), Some(expected)) if rule == expected => None,
                (Ok(rule), expected) => Some(format!(
                    "{}: refused with {rule}, expected {expected:?}",
                    case.name
                )),
                (Err(undiagnosed), _) => Some(format!(
                    "{}: no single rule refuses it: {undiagnosed}",
                    case.name
                )),
            }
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
fn strict_ingestion_refuses_each_schema_refused_family_shape_by_the_schema() {
    let corpus = corpus();
    let shapes: Vec<(&str, Option<LoadError>)> = corpus
        .iter()
        .filter(|case| SCHEMA_REFUSED_FAMILY_SHAPES.contains(&case.name.as_str()))
        .map(|case| {
            let model = JsonValue::Mapping(case.model().unwrap().clone());
            let text = parallax_yaml_json::to_json(&model).unwrap();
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
