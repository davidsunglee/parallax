//! An entity's `inheritance`, read and written in one place.

use std::borrow::Cow;

use parallax_core::{
    EntityReference, Inheritance, InheritanceMetadata, InheritanceStrategy, MisplacedFamilyFact,
};

use crate::element::{Element, Read, Vocabulary};
use crate::export::{Entries, Written, text};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    Root,
    AbstractSubtype,
    ConcreteSubtype,
}

impl Vocabulary for Role {
    const VALUES: &'static [Self] = &[Self::Root, Self::AbstractSubtype, Self::ConcreteSubtype];

    fn word(self) -> &'static str {
        match self {
            Self::Root => "root",
            Self::AbstractSubtype => "abstract-subtype",
            Self::ConcreteSubtype => "concrete-subtype",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Strategy {
    TablePerHierarchy,
    TablePerConcreteSubtype,
}

impl Vocabulary for Strategy {
    const VALUES: &'static [Self] = &[Self::TablePerHierarchy, Self::TablePerConcreteSubtype];

    fn word(self) -> &'static str {
        match self {
            Self::TablePerHierarchy => "table-per-hierarchy",
            Self::TablePerConcreteSubtype => "table-per-concrete-subtype",
        }
    }
}

/// The entity's position, and the family facts it states where the closed
/// shape has no place for them: a strategy on a subtype, or a tag on a
/// table-per-concrete-subtype root. The schema refuses both, so only the
/// family diagnosis reads one. Any other key a role does not take is the
/// schema violation it is.
pub(crate) fn read(
    element: &Element<'_>,
) -> Read<(Inheritance<EntityReference>, Vec<MisplacedFamilyFact>)> {
    let role = element
        .word::<Role>("role")?
        .ok_or_else(|| element.schema_refusal("required", "role is required".to_owned()))?;
    let strategy = element.word::<Strategy>("strategy")?;
    let tag_column = element
        .optional_at("tag")?
        .map(|tag| tag.text("column"))
        .transpose()?;
    let parent = element.optional_text("parent")?;
    let tag_value = element.optional_text("tagValue")?;
    let foreign = match role {
        Role::Root => parent.is_some() || tag_value.is_some(),
        Role::AbstractSubtype => tag_column.is_some() || tag_value.is_some(),
        Role::ConcreteSubtype => tag_column.is_some(),
    };
    if foreign {
        return Err(element.schema_refusal(
            "not",
            format!("the role {} does not take this key", role.word()),
        ));
    }
    match (role, parent) {
        (Role::Root, _) => root(element, strategy, tag_column),
        (_, None) => Err(element.schema_refusal("required", "parent is required".to_owned())),
        (_, Some(parent)) => {
            let parent = EntityReference::parse(parent);
            let misplaced = strategy.map(|_| MisplacedFamilyFact::SubtypeStrategy);
            let inheritance = if role == Role::AbstractSubtype {
                Inheritance::AbstractSubtype { parent }
            } else {
                Inheritance::ConcreteSubtype {
                    parent,
                    tag_value: tag_value.map(|value| Cow::Owned(value.to_owned())),
                }
            };
            Ok((inheritance, misplaced.into_iter().collect()))
        }
    }
}

fn root(
    element: &Element<'_>,
    strategy: Option<Strategy>,
    tag_column: Option<&str>,
) -> Read<(Inheritance<EntityReference>, Vec<MisplacedFamilyFact>)> {
    match (strategy, tag_column) {
        (Some(Strategy::TablePerHierarchy), Some(column)) => Ok((
            Inheritance::Root(InheritanceStrategy::TablePerHierarchy {
                tag_column: Cow::Owned(column.to_owned()),
            }),
            Vec::new(),
        )),
        (Some(Strategy::TablePerConcreteSubtype), tag_column) => Ok((
            Inheritance::Root(InheritanceStrategy::TablePerConcreteSubtype),
            tag_column
                .map(|_| MisplacedFamilyFact::TablePerConcreteSubtypeTag)
                .into_iter()
                .collect(),
        )),
        (Some(Strategy::TablePerHierarchy), None) => {
            Err(element.schema_refusal("required", "tag is required".to_owned()))
        }
        (None, _) => Err(element.schema_refusal("required", "strategy is required".to_owned())),
    }
}

pub(crate) fn write(inheritance: InheritanceMetadata<'_>) -> Written {
    match inheritance {
        InheritanceMetadata::Root(strategy) => {
            let (word, tag_column) = match strategy {
                InheritanceStrategy::TablePerHierarchy { tag_column } => {
                    (Strategy::TablePerHierarchy, Some(tag_column))
                }
                InheritanceStrategy::TablePerConcreteSubtype => {
                    (Strategy::TablePerConcreteSubtype, None)
                }
            };
            tag_column
                .map(|column| Entries::default().with("column", text(column)).build())
                .transpose()
                .and_then(|tag| {
                    Entries::default()
                        .with("strategy", text(word.word()))
                        .with("role", text(Role::Root.word()))
                        .with_optional("tag", tag)
                        .build()
                })
        }
        InheritanceMetadata::AbstractSubtype { parent } => Entries::default()
            .with("role", text(Role::AbstractSubtype.word()))
            .with("parent", text(&parent.identity().to_string()))
            .build(),
        InheritanceMetadata::ConcreteSubtype { parent, tag_value } => Entries::default()
            .with("role", text(Role::ConcreteSubtype.word()))
            .with("parent", text(&parent.identity().to_string()))
            .with_optional("tagValue", tag_value.map(text))
            .build(),
    }
}

#[cfg(test)]
mod tests;
