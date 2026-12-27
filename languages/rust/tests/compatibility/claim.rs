//! The cases the adapter's described claim selects, by
//! `m-conformance-adapter`'s capability filters applied here rather than by
//! the adapter's own classification, so a sweep grades every selected case.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use parallax_case_runner::case::named_dialects;
use parallax_conformance::Adapter;
use parallax_yaml_json::{JsonValue, parse_json};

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

pub fn cases(root: &Path) -> Vec<PathBuf> {
    let mut paths = yaml_files(&root.join("core/compatibility/cases"));
    paths.sort();
    paths
}

/// The capabilities `adapter` describes.
pub fn capabilities(adapter: &Adapter) -> JsonValue {
    match parse_json(&adapter.describe().to_json()).unwrap() {
        JsonValue::Mapping(described) => described.get("capabilities").unwrap().clone(),
        other => panic!("an envelope is an object, found {other:?}"),
    }
}

/// The strings listed at `key` of `value`, none where it lists none.
pub fn strings<'v>(value: &'v JsonValue, key: &str) -> Vec<&'v str> {
    match value {
        JsonValue::Mapping(mapping) => match mapping.get(key) {
            Some(JsonValue::Sequence(items)) => items
                .iter()
                .filter_map(|item| match item {
                    JsonValue::String(text) => Some(text.as_str()),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        },
        _ => Vec::new(),
    }
}

/// Whether `tag` is in `m-case-format`'s reserved module grammar
/// `^m-[a-z0-9]+(-[a-z0-9]+)*$`.
pub fn names_a_module(tag: &str) -> bool {
    let slug_part = |part: &str| {
        !part.is_empty()
            && part
                .chars()
                .all(|character| character.is_ascii_lowercase() || character.is_ascii_digit())
    };
    tag.strip_prefix("m-")
        .is_some_and(|slug| slug.split('-').all(slug_part))
}

/// Whether the claim `capabilities` describes selects `case` for `command`
/// in `dialect`, which a case naming its dialects has to name.
pub fn claims(capabilities: &JsonValue, command: &str, dialect: &str, case: &JsonValue) -> bool {
    let case_tags = match capabilities {
        JsonValue::Mapping(capabilities) => capabilities.get("caseTags").cloned(),
        _ => None,
    }
    .unwrap_or(JsonValue::Null);
    let (include, exclude) = (
        strings(&case_tags, "include"),
        strings(&case_tags, "exclude"),
    );
    let modules = strings(capabilities, "modules");
    let tags = strings(case, "tags");
    let (shape, named) = match case {
        JsonValue::Mapping(case) => (case.get("shape"), named_dialects(case)),
        _ => (None, BTreeSet::new()),
    };
    strings(capabilities, "commands").contains(&command)
        && strings(capabilities, "dialects").contains(&dialect)
        && (named.is_empty() || named.contains(dialect))
        && matches!(shape, Some(JsonValue::String(shape))
            if strings(capabilities, "caseShapes").contains(&shape.as_str()))
        && tags
            .iter()
            .filter(|tag| names_a_module(tag))
            .all(|module| modules.contains(module))
        && (include.is_empty() || tags.iter().any(|tag| include.contains(tag)))
        && !tags.iter().any(|tag| exclude.contains(tag))
}
