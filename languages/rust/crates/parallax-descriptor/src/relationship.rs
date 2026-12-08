//! A relationship, read and written in one place.

use crate::element::{Element, Read, Vocabulary};
use crate::entity::nonempty;
use crate::export::{Entries, Written, text, written_sequence};
use parallax_core::{
    Cardinality, EntityReference, NullPlacement, OrderDeclaration, RelationshipDeclaration,
    RelationshipKind, RelationshipMetadata, RelationshipOrderMetadata, SortDirection,
};

impl Vocabulary for Cardinality {
    const VALUES: &'static [Self] = &[Self::OneToOne, Self::ManyToOne, Self::OneToMany];

    fn word(self) -> &'static str {
        match self {
            Self::OneToOne => "one-to-one",
            Self::ManyToOne => "many-to-one",
            Self::OneToMany => "one-to-many",
        }
    }
}

impl Vocabulary for SortDirection {
    const VALUES: &'static [Self] = &[Self::Ascending, Self::Descending];

    fn word(self) -> &'static str {
        match self {
            Self::Ascending => "asc",
            Self::Descending => "desc",
        }
    }
}

impl Vocabulary for NullPlacement {
    const VALUES: &'static [Self] = &[Self::NullsFirst, Self::NullsLast];

    fn word(self) -> &'static str {
        match self {
            Self::NullsFirst => "first",
            Self::NullsLast => "last",
        }
    }
}

pub(crate) fn read(element: &Element<'_>) -> Read<RelationshipDeclaration> {
    let name = element.text("name")?.to_owned();
    let declaration = match element.optional_text("reverseOf")? {
        Some(reverse_of) => reverse(element, name, reverse_of)?,
        None => defining(element, name)?,
    };
    Ok(declaration.order_by(element.each("orderBy", order)?))
}

/// A reverse relationship: `reverseOf` names the peer's entity and, after
/// the final dot, the peer.
fn reverse(element: &Element<'_>, name: String, reverse_of: &str) -> Read<RelationshipDeclaration> {
    let (entity, relationship) = reverse_of.rsplit_once('.').ok_or_else(|| {
        element.schema_refusal(
            "pattern",
            "reverseOf names an entity and a relationship".to_owned(),
        )
    })?;
    Ok(RelationshipDeclaration::reverse(
        name,
        EntityReference::parse(entity),
        relationship.to_owned(),
    ))
}

fn defining(element: &Element<'_>, name: String) -> Read<RelationshipDeclaration> {
    let cardinality = element
        .word("cardinality")?
        .ok_or_else(|| element.schema_refusal("required", "cardinality is required".to_owned()))?;
    let join = element.at("join")?;
    let target = join.at("target")?;
    Ok(RelationshipDeclaration::defining(
        name,
        cardinality,
        join.text("source")?.to_owned(),
        EntityReference::parse(target.text("entity")?),
        target.text("attribute")?.to_owned(),
        element.flag("dependent")?,
    ))
}

fn order(element: &Element<'_>) -> Read<OrderDeclaration> {
    Ok(OrderDeclaration::new(
        element.text("attribute")?.to_owned(),
        element.word("direction")?.unwrap_or_default(),
        element.word("nulls")?.unwrap_or_default(),
    ))
}

pub(crate) fn write(relationship: RelationshipMetadata<'_>) -> Written {
    let entries = Entries::default().with("name", text(relationship.name()));
    let entries = match relationship.kind() {
        RelationshipKind::Defining {
            cardinality,
            join,
            dependent,
        } => {
            let target = Entries::default()
                .with("entity", text(&join.target_entity().identity().to_string()))
                .with("attribute", text(join.target().name()))
                .build()?;
            let join = Entries::default()
                .with("source", text(join.source().name()))
                .with("target", target)
                .build()?;
            entries
                .with("cardinality", text(cardinality.word()))
                .with("join", join)
                .with_flag("dependent", dependent)
        }
        RelationshipKind::Reverse { reverse_of } => entries.with(
            "reverseOf",
            text(&format!(
                "{}.{}",
                reverse_of.entity().identity(),
                reverse_of.name()
            )),
        ),
    };
    let order_by = written_sequence(relationship.order_by().map(write_order))?;
    entries.with_optional("orderBy", nonempty(order_by)).build()
}

fn write_order(term: RelationshipOrderMetadata<'_>) -> Written {
    Entries::default()
        .with("attribute", text(term.attribute().name()))
        .with_optional(
            "direction",
            (term.direction() != SortDirection::default()).then(|| text(term.direction().word())),
        )
        .with_optional(
            "nulls",
            (term.nulls() != NullPlacement::default()).then(|| text(term.nulls().word())),
        )
        .build()
}

#[cfg(test)]
mod tests;
