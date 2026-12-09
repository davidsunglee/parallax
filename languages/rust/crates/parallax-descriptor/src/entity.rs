use std::borrow::Cow;

use parallax_core::{
    EntityDeclaration, EntityIdentity, EntityMetadata, PersistenceMode, StorageLayout, Temporality,
};
use parallax_yaml_json::JsonValue;

use crate::element::{Element, ElementResult, Vocabulary, both};
use crate::export::{Entries, ExportError, Written, text, written_sequence};
use crate::{attribute, index, inheritance, relationship, value_object};

impl Vocabulary for PersistenceMode {
    const VALUES: &'static [Self] = &[Self::ReadWrite, Self::ReadOnly];

    fn word(self) -> &'static str {
        match self {
            Self::ReadWrite => "read-write",
            Self::ReadOnly => "read-only",
        }
    }
}

impl Vocabulary for Temporality {
    const VALUES: &'static [Self] = &[Self::Nontemporal, Self::TransactionTime, Self::Bitemporal];

    fn word(self) -> &'static str {
        match self {
            Self::Nontemporal => "nontemporal",
            Self::TransactionTime => "transaction-time",
            Self::Bitemporal => "bitemporal",
        }
    }
}

/// The entities of a descriptor: its single `entity`, or each of `entities`.
pub(crate) fn read_all(descriptor: &Element<'_>) -> ElementResult<Vec<EntityDeclaration>> {
    match descriptor.optional_at("entity")? {
        Some(entity) => read(&entity).map(|declaration| vec![declaration]),
        None => descriptor.each("entities", read),
    }
}

fn read(element: &Element<'_>) -> ElementResult<EntityDeclaration> {
    let identity = EntityIdentity::from_strings(
        element.optional_text("namespace")?.map(str::to_owned),
        element.text("name")?.to_owned(),
    );
    let (inheritance, misplaced) = element
        .optional_at("inheritance")?
        .map(|inheritance| inheritance::read(&inheritance))
        .transpose()?
        .unzip();
    let declaration = EntityDeclaration::new(identity)
        .table(element.optional_text("table")?.map(str::to_owned))
        .persistence(element.word("persistence")?)
        .temporality(element.word("temporality")?)
        .storage(read_layout(element)?)
        .inheritance(inheritance)
        .misplaced(misplaced.into_iter().flatten());
    // An endpoint name a subtype authors is formation's to judge.
    let deriving = declaration.deriving_temporality();
    let (((attributes, relationships), indices), value_objects) = both(
        both(
            both(
                element.each("attributes", |attribute| {
                    attribute::read(attribute, deriving)
                }),
                element.each("relationships", relationship::read),
            ),
            element.each("indices", index::read),
        ),
        element.each("valueObjects", value_object::read),
    )?;
    Ok(declaration
        .attributes(attributes)
        .relationships(relationships)
        .indices(indices)
        .value_objects(value_objects))
}

/// The declared layout: a document's structured column, or none, the only
/// spelling of columns.
fn read_layout(element: &Element<'_>) -> ElementResult<Option<StorageLayout>> {
    element
        .optional_at("layout")?
        .map(|layout| {
            layout
                .at("document")?
                .text("column")
                .map(|column| StorageLayout::Document {
                    column: Cow::Owned(column.to_owned()),
                })
        })
        .transpose()
}

/// The declared layout, when it is a document: columns has no spelling.
fn write_layout(layout: Option<&StorageLayout>) -> Result<Option<JsonValue>, ExportError> {
    match layout {
        Some(StorageLayout::Document { column }) => {
            let document = Entries::default().with("column", text(column)).build()?;
            Entries::default()
                .with("document", document)
                .build()
                .map(Some)
        }
        Some(StorageLayout::Columns) | None => Ok(None),
    }
}

/// The descriptor of the entities: the single-`entity` form for one entity,
/// `entities` for more.
pub(crate) fn write_all(entities: Vec<JsonValue>) -> Written {
    let entities = match <[JsonValue; 1]>::try_from(entities) {
        Ok([entity]) => ("entity", entity),
        Err(entities) => ("entities", JsonValue::Sequence(entities)),
    };
    Entries::default().with(entities.0, entities.1).build()
}

/// The entity's own declaration, less core's omission set. Persistence,
/// layout and temporality are its family root's to declare, so only a root
/// or a standalone entity writes them.
pub(crate) fn write(entity: EntityMetadata<'_>) -> Written {
    let identity = entity.identity();
    let persistence = entity.declared_persistence().unwrap_or_default();
    let temporality = entity.declared_temporality().unwrap_or_default();
    let attributes = written_sequence(entity.authored_attributes().map(attribute::write))?;
    let relationships = written_sequence(entity.declared_relationships().map(relationship::write))?;
    let indices = written_sequence(entity.authored_indices().map(index::write))?;
    let value_objects = written_sequence(entity.declared_value_objects().map(value_object::write))?;
    let layout = write_layout(entity.declared_storage())?;
    let inheritance = entity.inheritance().map(inheritance::write).transpose()?;
    Entries::default()
        .with("name", text(identity.name()))
        .with_optional("namespace", identity.namespace().map(text))
        .with_optional("table", entity.table().map(text))
        .with_optional(
            "persistence",
            (persistence != PersistenceMode::ReadWrite).then(|| text(persistence.word())),
        )
        .with_optional("layout", layout)
        .with_optional(
            "temporality",
            (temporality != Temporality::Nontemporal).then(|| text(temporality.word())),
        )
        .with_optional("attributes", nonempty(attributes))
        .with_optional("relationships", nonempty(relationships))
        .with_optional("indices", nonempty(indices))
        .with_optional("valueObjects", nonempty(value_objects))
        .with_optional("inheritance", inheritance)
        .build()
}

pub(crate) fn nonempty(sequence: JsonValue) -> Option<JsonValue> {
    Some(sequence)
        .filter(|sequence| !matches!(sequence, JsonValue::Sequence(items) if items.is_empty()))
}
