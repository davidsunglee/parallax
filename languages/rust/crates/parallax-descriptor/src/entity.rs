use parallax_core::{
    EntityDeclaration, EntityIdentity, EntityMetadata, Inheritance, PersistenceMode, Temporality,
};
use parallax_yaml_json::Document;

use crate::element::{Element, Read, Vocabulary, both};
use crate::export::{Entries, Written, text, written_sequence};
use crate::{attribute, index, inheritance};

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

/// The entities of a document: its single `entity`, or each of `entities`.
pub(crate) fn read_all(document: &Element<'_>) -> Read<Vec<EntityDeclaration>> {
    match document.optional_at("entity")? {
        Some(entity) => read(&entity).map(|declaration| vec![declaration]),
        None => document.each("entities", read),
    }
}

fn read(element: &Element<'_>) -> Read<EntityDeclaration> {
    let identity = EntityIdentity::from_strings(
        element.optional_text("namespace")?.map(str::to_owned),
        element.text("name")?.to_owned(),
    );
    let temporality = element.word("temporality")?;
    let (inheritance, misplaced) = element
        .optional_at("inheritance")?
        .map(|inheritance| inheritance::read(&inheritance))
        .transpose()?
        .unzip();
    // A subtype's profile is its root's to declare and derives no endpoint, so
    // an endpoint name it authors is formation's to judge.
    let deriving = match inheritance {
        Some(Inheritance::AbstractSubtype { .. } | Inheritance::ConcreteSubtype { .. }) => {
            Temporality::Nontemporal
        }
        _ => temporality.unwrap_or_default(),
    };
    let (attributes, indices) = both(
        element.each("attributes", |attribute| {
            attribute::read(attribute, deriving)
        }),
        element.each("indices", index::read),
    )?;
    Ok(EntityDeclaration::new(identity)
        .table(element.optional_text("table")?.map(str::to_owned))
        .persistence(element.word("persistence")?)
        .temporality(temporality)
        .attributes(attributes)
        .indices(indices)
        .inheritance(inheritance)
        .misplaced(misplaced.into_iter().flatten()))
}

/// The document of the entities: the single-`entity` form for one entity,
/// `entities` for more.
pub(crate) fn write_all(entities: Vec<Document>) -> Written {
    let entities = match <[Document; 1]>::try_from(entities) {
        Ok([entity]) => ("entity", entity),
        Err(entities) => ("entities", Document::Sequence(entities)),
    };
    Entries::default().with(entities.0, entities.1).build()
}

/// The entity's own declaration, less core's omission set. Persistence and
/// temporality are its family root's to declare, so only a root or a
/// standalone entity writes them.
pub(crate) fn write(entity: EntityMetadata<'_>) -> Written {
    let identity = entity.identity();
    let persistence = entity.declared_persistence().unwrap_or_default();
    let temporality = entity.declared_temporality().unwrap_or_default();
    let attributes = written_sequence(entity.authored_attributes().map(attribute::write))?;
    let indices = written_sequence(entity.authored_indices().map(index::write))?;
    let inheritance = entity.inheritance().map(inheritance::write).transpose()?;
    Entries::default()
        .with("name", text(identity.name()))
        .with_optional("namespace", identity.namespace().map(text))
        .with_optional("table", entity.table().map(text))
        .with_optional(
            "persistence",
            (persistence != PersistenceMode::ReadWrite).then(|| text(persistence.word())),
        )
        .with_optional(
            "temporality",
            (temporality != Temporality::Nontemporal).then(|| text(temporality.word())),
        )
        .with_optional("attributes", nonempty(attributes))
        .with_optional("indices", nonempty(indices))
        .with_optional("inheritance", inheritance)
        .build()
}

fn nonempty(sequence: Document) -> Option<Document> {
    Some(sequence)
        .filter(|sequence| !matches!(sequence, Document::Sequence(items) if items.is_empty()))
}
