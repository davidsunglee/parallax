//! Every rejected case whose inline model uses only what formation builds so
//! far, ingested through the public JSON door and refused with exactly its
//! named rule.

use std::fs;
use std::path::{Path, PathBuf};

use parallax_descriptor::LoadError;
use parallax_yaml_json::{Document, Mapping};

/// The modules whose rules formation enforces so far.
const FORMED_MODULES: [&str; 5] = [
    "m-metamodel",
    "m-model-formation",
    "m-descriptor",
    "m-pk-gen",
    "m-concurrency",
];

/// The entity keys of constructs formation does not build yet.
const UNFORMED_ENTITY_KEYS: [&str; 5] = [
    "relationships",
    "valueObjects",
    "parent",
    "inheritance",
    "layout",
];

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

/// The mismatch between the refusal and the case's rule, if any.
fn judge(model: &Mapping, rule: &str) -> Option<String> {
    let json = parallax_yaml_json::to_json(&Document::Mapping(model.clone())).unwrap();
    match parallax_descriptor::from_json(&json) {
        Ok(_) => Some("the model was accepted".to_owned()),
        Err(LoadError::Descriptor(error)) => Some(format!("ingestion refused it: {error}")),
        Err(LoadError::Model(issues)) => match issues.iter().collect::<Vec<_>>()[..] {
            [issue] if issue.code() == rule => None,
            _ => Some(format!(
                "refused with other than exactly its rule: {issues}"
            )),
        },
    }
}

#[test]
fn every_formed_rejected_model_is_refused_with_exactly_its_rule() {
    let mut paths: Vec<PathBuf> = fs::read_dir(cases())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "yaml")
        })
        .collect();
    paths.sort();
    let documents: Vec<(String, Document)> = paths
        .iter()
        .map(|path| {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            let document = parallax_yaml_json::parse_yaml(&fs::read_to_string(path).unwrap())
                .unwrap_or_else(|error| panic!("{name}: {error}"));
            (name, document)
        })
        .collect();
    let judged: Vec<(&str, Option<String>)> = documents
        .iter()
        .filter_map(|(name, document)| {
            formed_rejection(mapping(document, name))
                .map(|(model, rule)| (name.as_str(), judge(model, rule)))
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
    for module in ["m-metamodel", "m-pk-gen"] {
        assert!(
            judged.iter().any(|(name, _)| name.starts_with(module)),
            "the sweep graded a {module} case"
        );
    }
}
