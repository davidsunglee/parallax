//! Every corpus model through the public descriptor doors: export reproduces
//! the authored descriptor, enumerates entities in the model's order, and
//! re-imports from both formats without drift into a model that exports the
//! same bytes.

use std::fs;
use std::path::{Path, PathBuf};

use parallax_descriptor::{check_drift, from_json, from_yaml, to_json, to_json_value, to_yaml};
use parallax_yaml_json::{JsonValue, Mapping};

fn models() -> Vec<(String, String)> {
    let root =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../../core/compatibility/models");
    let mut paths: Vec<PathBuf> = fs::read_dir(root)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "yaml")
        })
        .collect();
    paths.sort();
    paths
        .into_iter()
        .map(|path| {
            (
                path.file_name().unwrap().to_string_lossy().into_owned(),
                fs::read_to_string(&path).unwrap(),
            )
        })
        .collect()
}

fn text<'d>(mapping: &'d Mapping, key: &str) -> Option<&'d str> {
    match mapping.get(key) {
        Some(JsonValue::String(text)) => Some(text),
        _ => None,
    }
}

fn identity(entity: &JsonValue) -> (Option<&str>, Option<&str>) {
    match entity {
        JsonValue::Mapping(entity) => (text(entity, "namespace"), text(entity, "name")),
        _ => (None, None),
    }
}

fn entities(descriptor: &JsonValue) -> Vec<&JsonValue> {
    let JsonValue::Mapping(root) = descriptor else {
        return Vec::new();
    };
    match (root.get("entities"), root.get("entity")) {
        (Some(JsonValue::Sequence(entities)), _) => entities.iter().collect(),
        (_, Some(entity)) => vec![entity],
        _ => Vec::new(),
    }
}

/// The descriptor with every mapping's keys sorted and the entity sequence in
/// identity order: everything else compares exactly as written.
fn order_free(descriptor: &JsonValue) -> JsonValue {
    let normalized = sorted_keys(descriptor);
    let JsonValue::Mapping(root) = &normalized else {
        return normalized;
    };
    let entries = root.iter().map(|(key, value)| {
        let value = match (key, value) {
            ("entities", JsonValue::Sequence(entities)) => {
                let mut entities = entities.clone();
                entities.sort_by(|left, right| identity(left).cmp(&identity(right)));
                JsonValue::Sequence(entities)
            }
            _ => value.clone(),
        };
        (key.to_owned(), value)
    });
    JsonValue::Mapping(Mapping::from_entries(entries).unwrap())
}

fn sorted_keys(value: &JsonValue) -> JsonValue {
    match value {
        JsonValue::Mapping(mapping) => {
            let mut entries: Vec<(String, JsonValue)> = mapping
                .iter()
                .map(|(key, value)| (key.to_owned(), sorted_keys(value)))
                .collect();
            entries.sort_by(|left, right| left.0.cmp(&right.0));
            JsonValue::Mapping(Mapping::from_entries(entries).unwrap())
        }
        JsonValue::Sequence(items) => JsonValue::Sequence(items.iter().map(sorted_keys).collect()),
        other => other.clone(),
    }
}

/// Every way the model's export departs from its contract.
fn judge(source: &str) -> Vec<String> {
    let model = match from_yaml(source) {
        Ok(model) => model,
        Err(error) => return vec![format!("refused: {error}")],
    };
    let authored = parallax_yaml_json::parse_yaml(source).unwrap();
    let exported = to_json_value(&model).unwrap();
    let mut failures = Vec::new();
    if order_free(&exported) != order_free(&authored) {
        failures.push(format!(
            "export differs from the authored descriptor:\n{}",
            to_yaml(&model).unwrap()
        ));
    }
    let model_order: Vec<(Option<&str>, Option<&str>)> = model
        .entities()
        .map(|entity| {
            (
                entity.identity().namespace(),
                Some(entity.identity().name()),
            )
        })
        .collect();
    let exported_order: Vec<_> = entities(&exported).into_iter().map(identity).collect();
    if exported_order != model_order {
        failures.push("export does not enumerate entities in the model's order".to_owned());
    }
    let (yaml, json) = (to_yaml(&model).unwrap(), to_json(&model).unwrap());
    for (format, reimported) in [("YAML", from_yaml(&yaml)), ("JSON", from_json(&json))] {
        match reimported {
            Ok(reimported) => {
                if let Err(drift) = check_drift(&model, &reimported) {
                    failures.push(format!("the {format} export drifts: {drift}"));
                }
                if to_yaml(&reimported).unwrap() != yaml || to_json(&reimported).unwrap() != json {
                    failures.push(format!("the {format} re-import exports other bytes"));
                }
            }
            Err(error) => failures.push(format!("the {format} export is refused: {error}")),
        }
    }
    failures
}

#[test]
fn every_corpus_model_exports_canonically_and_round_trips_without_drift() {
    let models = models();
    let failures: Vec<String> = models
        .iter()
        .flat_map(|(name, source)| {
            judge(source)
                .into_iter()
                .map(move |failure| format!("{name}: {failure}"))
        })
        .collect();
    assert!(models.len() > 100, "the sweep read the corpus");
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
}
