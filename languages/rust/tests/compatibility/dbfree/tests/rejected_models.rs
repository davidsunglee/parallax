//! Every rejected case whose inline model uses only what formation builds so
//! far, diagnosed through the public JSON door with exactly its named rule.

use std::fs;
use std::path::{Path, PathBuf};

use parallax_descriptor::{DescriptorError, LoadError, Undiagnosed};
use parallax_yaml_json::{Document, Mapping};

/// The modules whose rules formation enforces so far.
const FORMED_MODULES: [&str; 6] = [
    "m-metamodel",
    "m-model-formation",
    "m-descriptor",
    "m-pk-gen",
    "m-concurrency",
    "m-inheritance",
];

/// The entity keys of constructs formation does not build yet.
const UNFORMED_ENTITY_KEYS: [&str; 3] = ["relationships", "valueObjects", "layout"];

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

/// A case whose rule core's formation contract does not emit, with the code
/// formation reports instead: `m-metamodel` and `m-inheritance` give an
/// unknown parent the foundational reference code, while the case names
/// `inheritance-unknown-parent`, which no formation owner declares.
const DISAGREEING: [(&str, &str); 1] = [(
    "m-inheritance-020-rejected-unknown-parent.yaml",
    "metamodel-unresolved-entity-reference",
)];

fn cases() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../../core/compatibility/cases")
}

fn mapping<'a>(document: &'a Document, what: &str) -> &'a Mapping {
    match document {
        Document::Mapping(mapping) => mapping,
        other => panic!("{what} is a mapping, found {other:?}"),
    }
}

fn texts<'a>(mapping: &'a Mapping, key: &str) -> Vec<&'a str> {
    match mapping.get(key) {
        Some(Document::Sequence(items)) => items
            .iter()
            .filter_map(|item| match item {
                Document::String(text) => Some(text.as_str()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn entities(model: &Mapping) -> Vec<&Mapping> {
    match (model.get("entities"), model.get("entity")) {
        (Some(Document::Sequence(entities)), _) => entities
            .iter()
            .map(|entity| mapping(entity, "an entity"))
            .collect(),
        (_, Some(entity)) => vec![mapping(entity, "an entity")],
        _ => Vec::new(),
    }
}

/// The inline model and the rule it is refused with, when the case is a
/// rejected model whose every module and construct formation already builds.
fn formed_rejection(case: &Mapping) -> Option<(&Mapping, &str)> {
    let rejected =
        matches!(case.get("shape"), Some(Document::String(shape)) if shape == "rejected");
    let model = case
        .get("when")
        .and_then(|when| mapping(when, "when").get("model"))
        .map(|model| mapping(model, "the model"))?;
    let formed = texts(case, "tags")
        .iter()
        .filter(|tag| tag.starts_with("m-"))
        .all(|tag| FORMED_MODULES.contains(tag))
        && entities(model).iter().all(|entity| {
            UNFORMED_ENTITY_KEYS
                .iter()
                .all(|key| entity.get(key).is_none())
        });
    let rule = match mapping(case.get("then")?, "then").get("rejectedRule") {
        Some(Document::String(rule)) => rule.as_str(),
        _ => return None,
    };
    (rejected && formed).then_some((model, rule))
}

fn json(model: &Mapping) -> String {
    parallax_yaml_json::to_json(&Document::Mapping(model.clone())).unwrap()
}

/// The mismatch between the diagnosis and the case's rule, if any.
fn judge(name: &str, model: &Mapping, rule: &str) -> Option<String> {
    let expected = DISAGREEING
        .iter()
        .find(|(case, _)| *case == name)
        .map_or(rule, |(_, code)| code);
    match parallax_descriptor::diagnose_json(&json(model)) {
        Ok(issue) if issue.code() == expected => None,
        Ok(issue) => Some(format!("diagnosed {}", issue.code())),
        Err(Undiagnosed::Accepted) => Some("the model was accepted".to_owned()),
        Err(undiagnosed) => Some(format!("no single issue answers: {undiagnosed}")),
    }
}

/// Every case file, by name, as a document.
fn case_documents() -> Vec<(String, Document)> {
    let mut paths: Vec<PathBuf> = fs::read_dir(cases())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "yaml")
        })
        .collect();
    paths.sort();
    paths
        .iter()
        .map(|path| {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            let document = parallax_yaml_json::parse_yaml(&fs::read_to_string(path).unwrap())
                .unwrap_or_else(|error| panic!("{name}: {error}"));
            (name, document)
        })
        .collect()
}

#[test]
fn every_formed_rejected_model_is_diagnosed_with_exactly_its_rule() {
    let documents = case_documents();
    let judged: Vec<(&str, Option<String>)> = documents
        .iter()
        .filter_map(|(name, document)| {
            formed_rejection(mapping(document, name))
                .map(|(model, rule)| (name.as_str(), judge(name, model, rule)))
        })
        .collect();
    let failures: Vec<String> = judged
        .iter()
        .filter_map(|(name, failure)| failure.as_ref().map(|failure| format!("{name}: {failure}")))
        .collect();
    assert!(
        failures.is_empty(),
        "{} of {} cases failed:\n{}",
        failures.len(),
        judged.len(),
        failures.join("\n")
    );
    for module in ["m-metamodel", "m-pk-gen", "m-inheritance"] {
        assert!(
            judged.iter().any(|(name, _)| name.starts_with(module)),
            "the sweep graded a {module} case"
        );
    }
    for name in SCHEMA_REFUSED_FAMILY_SHAPES
        .iter()
        .chain(DISAGREEING.iter().map(|(name, _)| name))
    {
        assert!(
            judged.iter().any(|(judged, _)| judged == name),
            "the sweep graded {name}"
        );
    }
}

#[test]
fn strict_ingestion_refuses_each_schema_refused_family_shape_by_the_schema() {
    let documents = case_documents();
    let shapes: Vec<(&str, Option<LoadError>)> = documents
        .iter()
        .filter(|(name, _)| SCHEMA_REFUSED_FAMILY_SHAPES.contains(&name.as_str()))
        .filter_map(|(name, document)| {
            formed_rejection(mapping(document, name)).map(|(model, _)| {
                (
                    name.as_str(),
                    parallax_descriptor::from_json(&json(model)).err(),
                )
            })
        })
        .collect();
    assert_eq!(shapes.len(), SCHEMA_REFUSED_FAMILY_SHAPES.len());
    let not_schema_errors: Vec<&str> = shapes
        .iter()
        .filter(|(_, refusal)| {
            !matches!(
                refusal,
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
