//! What a case names beside itself in the corpus: its model, the fixtures
//! that model's rows start from, and the binding that places it.

use std::fs;
use std::path::Path;

use parallax::{DomainModel, EntityIdentity, EntityMetadata};
use parallax_postgres::{PostgresBinding, PostgresSequence, PostgresTable};
use parallax_yaml_json::{JsonValue, Mapping};

/// The compatibility directory, relative to the repository root.
const COMPATIBILITY: &str = "core/compatibility";

/// Why the adapter cannot assemble what a case runs against.
pub(crate) type Unassembled = String;

/// The YAML document at `path` beneath the compatibility directory.
pub(crate) fn document(root: &Path, path: &str) -> Result<JsonValue, Unassembled> {
    let text = fs::read_to_string(root.join(COMPATIBILITY).join(path))
        .map_err(|error| format!("cannot read {path}: {error}"))?;
    parallax_yaml_json::parse_yaml(&text).map_err(|error| format!("cannot read {path}: {error}"))
}

/// The model the descriptor at `path` forms.
pub(crate) fn model(root: &Path, path: &str) -> Result<DomainModel, Unassembled> {
    let text = fs::read_to_string(root.join(COMPATIBILITY).join(path))
        .map_err(|error| format!("cannot read {path}: {error}"))?;
    parallax_descriptor::from_yaml(&text).map_err(|error| format!("{path} forms no model: {error}"))
}

/// The fixture rows of the model at `path`, by entity: its sibling fixture
/// document, or none where the model has no fixtures.
pub(crate) fn fixtures(root: &Path, path: &str) -> Result<Mapping, Unassembled> {
    let stem = Path::new(path)
        .file_stem()
        .map_or_else(String::new, |stem| stem.to_string_lossy().into_owned());
    let fixtures = format!("fixtures/{stem}.yaml");
    if !root.join(COMPATIBILITY).join(&fixtures).exists() {
        return Ok(Mapping::default());
    }
    match document(root, &fixtures)? {
        JsonValue::Mapping(rows) => Ok(rows),
        _ => Err(format!("{fixtures} is not a mapping")),
    }
}

/// The corpus-wide default binding's Postgres document.
pub(crate) fn default_binding(root: &Path) -> Result<JsonValue, Unassembled> {
    match document(root, "bindings/default.yaml")? {
        JsonValue::Mapping(bindings) => bindings
            .get("postgres")
            .cloned()
            .ok_or_else(|| "the default binding has no postgres document".to_owned()),
        _ => Err("the default binding is not a mapping".to_owned()),
    }
}

/// The entity `name` spells canonically in `model`.
pub(crate) fn entity<'m>(
    model: &'m DomainModel,
    name: &str,
) -> Result<EntityMetadata<'m>, Unassembled> {
    model
        .entities()
        .find(|entity| entity.identity().to_string() == name)
        .ok_or_else(|| format!("the model declares no entity {name}"))
}

/// The issue code of a binding document carrying a key its position does
/// not define (`m-database-binding` *Definition diagnostics*).
pub(crate) const BINDING_FIELD_UNKNOWN: &str = "binding-field-unknown";

/// Why a binding document builds no typed binding.
#[derive(Debug)]
pub(crate) enum Unread {
    /// An object carries a key its position does not define, which the
    /// closed binding format refuses before the binding is resolved.
    FieldUnknown(String),
    /// The document has a shape the adapter does not translate.
    Untranslated(Unassembled),
}

impl From<Unassembled> for Unread {
    fn from(reason: Unassembled) -> Self {
        Self::Untranslated(reason)
    }
}

impl From<Unread> for Unassembled {
    fn from(unread: Unread) -> Self {
        match unread {
            Unread::FieldUnknown(reason) | Unread::Untranslated(reason) => reason,
        }
    }
}

/// The typed binding a Postgres binding document spells, built through the
/// calls an application makes. Every object is closed: a key its position
/// does not define refuses the document, as the binding format does. Any
/// other document refused for its shape alone is not translated: its walk
/// is a document reader's, which this adapter is not.
pub(crate) fn binding(document: &JsonValue) -> Result<PostgresBinding, Unread> {
    let document = mapping(document, "the binding document")?;
    known(
        document,
        &[
            "format_version",
            "backend",
            "default",
            "namespaces",
            "entities",
            "sequences",
        ],
        "the binding document",
    )?;
    let schema = |entry: &Mapping, at: &str| match entry.get("schema") {
        None => Ok(None),
        Some(JsonValue::String(schema)) => Ok(Some(schema.clone())),
        Some(_) => Err(format!("{at}'s schema is not a string")),
    };
    let name = |entry: &Mapping, key: &str, at: &str| match entry.get(key) {
        None => Ok(None),
        Some(JsonValue::String(name)) => Ok(Some(name.clone())),
        Some(_) => Err(format!("{at}'s {key} is not a string")),
    };
    let section = |key: &str| match document.get(key) {
        None => Ok(Vec::new()),
        Some(section) => mapping(section, key).map(|section| {
            section
                .iter()
                .map(|(entry, value)| (entry.to_owned(), value))
                .collect()
        }),
    };
    let default = match document.get("default") {
        None => None,
        Some(default) => {
            let default = mapping(default, "default")?;
            known(default, &["schema"], "default")?;
            schema(default, "default")?
        }
    };
    let binding = default
        .into_iter()
        .fold(PostgresBinding::default(), PostgresBinding::default_schema);
    let binding = section("namespaces")?.into_iter().try_fold(
        binding,
        |binding, (namespace, location)| {
            let location = mapping(location, &namespace)?;
            known(location, &["schema"], &namespace)?;
            schema(location, &namespace)?
                .map(|schema| binding.namespace(namespace.clone(), schema))
                .ok_or_else(|| format!("namespace {namespace} names no schema"))
        },
    )?;
    let binding =
        section("entities")?
            .into_iter()
            .try_fold(binding, |binding, (identity, entry)| {
                let entry = mapping(entry, &identity)?;
                known(entry, &["schema", "table"], &identity)?;
                let table = schema(entry, &identity)?
                    .into_iter()
                    .fold(PostgresTable::default(), PostgresTable::schema);
                let table = name(entry, "table", &identity)?
                    .into_iter()
                    .fold(table, PostgresTable::name);
                Ok::<_, Unassembled>(binding.entity(parsed(&identity), table))
            })?;
    section("sequences")?
        .into_iter()
        .try_fold(binding, |binding, (allocator, entry)| {
            let entry = mapping(entry, &allocator)?;
            known(entry, &["schema", "sequence"], &allocator)?;
            let sequence = schema(entry, &allocator)?
                .into_iter()
                .fold(PostgresSequence::default(), PostgresSequence::schema);
            let sequence = name(entry, "sequence", &allocator)?
                .into_iter()
                .fold(sequence, PostgresSequence::name);
            Ok(binding.sequence(allocator, sequence))
        })
}

/// The Entity identity `canonical` spells: its namespace before the last
/// dot, and its name after it.
fn parsed(canonical: &str) -> EntityIdentity {
    match canonical.rsplit_once('.') {
        Some((namespace, name)) => {
            EntityIdentity::from_strings(Some(namespace.to_owned()), name.to_owned())
        }
        None => EntityIdentity::from_strings(None, canonical.to_owned()),
    }
}

fn mapping<'d>(value: &'d JsonValue, at: &str) -> Result<&'d Mapping, Unassembled> {
    match value {
        JsonValue::Mapping(mapping) => Ok(mapping),
        _ => Err(format!("{at} is not a mapping")),
    }
}

fn known(mapping: &Mapping, keys: &[&str], at: &str) -> Result<(), Unread> {
    mapping
        .iter()
        .find(|(key, _)| !keys.contains(key))
        .map_or(Ok(()), |(key, _)| {
            Err(Unread::FieldUnknown(format!(
                "{at} carries the key {key}, which its position does not define"
            )))
        })
}
