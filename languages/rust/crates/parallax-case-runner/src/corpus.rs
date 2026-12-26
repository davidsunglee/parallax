//! What a case names beside itself in the corpus: its model, the fixtures
//! that model's rows start from, and the binding that places it.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use parallax::{BindingDocument, BindingRefusal, DomainModel, EntityMetadata};
use parallax_core::entity_named;
use parallax_postgres::PostgresBinding;
use parallax_yaml_json::{JsonValue, Mapping, from_value};

use crate::case::is_yaml;

/// The compatibility directory, relative to the repository root.
const COMPATIBILITY: &str = "core/compatibility";

/// Why what a case runs against cannot be assembled.
pub type Unassembled = String;

/// The YAML files beneath `directory`, at any depth.
pub(crate) fn files(directory: &Path) -> io::Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(directory)? {
        let path = entry?.path();
        if path.is_dir() {
            found.extend(files(&path)?);
        } else if is_yaml(&path) {
            found.push(path);
        }
    }
    Ok(found)
}

/// The YAML document at `path` beneath the compatibility directory.
fn document(root: &Path, path: &str) -> Result<JsonValue, Unassembled> {
    let text = fs::read_to_string(root.join(COMPATIBILITY).join(path))
        .map_err(|error| format!("cannot read {path}: {error}"))?;
    parallax_yaml_json::parse_yaml(&text).map_err(|error| format!("cannot read {path}: {error}"))
}

/// The model the descriptor at `path` forms.
///
/// # Errors
///
/// The descriptor is unreadable or forms no model.
pub(crate) fn model(root: &Path, path: &str) -> Result<DomainModel, Unassembled> {
    let text = fs::read_to_string(root.join(COMPATIBILITY).join(path))
        .map_err(|error| format!("cannot read {path}: {error}"))?;
    parallax_descriptor::from_yaml(&text).map_err(|error| format!("{path} forms no model: {error}"))
}

/// The file stem of the descriptor at `path`, which names the model's fixtures
/// and the edition a case's model is prepared under.
pub(crate) fn stem(path: &str) -> String {
    Path::new(path)
        .file_stem()
        .map_or_else(String::new, |stem| stem.to_string_lossy().into_owned())
}

/// The fixture rows of the model at `path`, by entity: its sibling fixture
/// document, or none where the model has no fixtures.
pub(crate) fn fixtures(root: &Path, path: &str) -> Result<Mapping, Unassembled> {
    let fixtures = format!("fixtures/{}.yaml", stem(path));
    if !root.join(COMPATIBILITY).join(&fixtures).exists() {
        return Ok(Mapping::default());
    }
    match document(root, &fixtures)? {
        JsonValue::Mapping(rows) => Ok(rows),
        _ => Err(format!("{fixtures} is not a mapping")),
    }
}

/// The corpus-wide default binding's Postgres document.
///
/// # Errors
///
/// The binding file is unreadable or holds no Postgres document.
pub(crate) fn default_binding(root: &Path) -> Result<JsonValue, Unassembled> {
    match document(root, "bindings/default.yaml")? {
        JsonValue::Mapping(bindings) => bindings
            .get("postgres")
            .cloned()
            .ok_or_else(|| "the default binding has no postgres document".to_owned()),
        _ => Err("the default binding is not a mapping".to_owned()),
    }
}

/// The entity `name` spells in `model`, canonically or by a bare name, as a
/// query's target does.
pub(crate) fn entity<'m>(
    model: &'m DomainModel,
    name: &str,
) -> Result<EntityMetadata<'m>, Unassembled> {
    entity_named(model, name).map_err(|error| error.to_string())
}

/// Why a binding document gives no binding.
#[derive(Debug)]
pub(crate) enum Unread {
    /// The binding is refused for its own shape.
    Refused(BindingRefusal),
    /// The tree is no binding document a deserializer reads.
    Unreadable(Unassembled),
}

impl From<Unassembled> for Unread {
    fn from(reason: Unassembled) -> Self {
        Self::Unreadable(reason)
    }
}

impl From<Unread> for Unassembled {
    fn from(unread: Unread) -> Self {
        match unread {
            Unread::Refused(refusal) => refusal.to_string(),
            Unread::Unreadable(reason) => reason,
        }
    }
}

/// The binding a Postgres binding document spells, read through the public
/// deserializer and conversion an application uses.
///
/// # Errors
///
/// The document reads as no binding, or as one refused for its own shape.
pub(crate) fn binding(document: &JsonValue) -> Result<PostgresBinding, Unread> {
    let document = from_value::<BindingDocument>(document)
        .map_err(|error| Unread::Unreadable(format!("the binding does not read: {error}")))?;
    PostgresBinding::try_from(document).map_err(Unread::Refused)
}
