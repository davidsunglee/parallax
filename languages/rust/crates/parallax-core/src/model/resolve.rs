//! Foundational resolution: the declarations become one indexed model, or
//! every foundational issue that blocks it.

use std::collections::{HashMap, HashSet};

use super::declaration::{EntityDeclaration, IndexDeclaration};
use super::domain_model::{
    AttributeId, CandidateDomainModel, EntityData, EntityId, IndexData, Model,
};
use super::identity::{EntityIdentity, Name, is_member_identifier};
use super::issue::{Issue, IssueCode, ModelLocation};

#[derive(Debug, Clone, Copy)]
pub(crate) enum ResolutionCode {
    InvalidEntityIdentity,
    DuplicateEntityIdentity,
    LocalMemberCollision,
    TemporalMemberReserved,
    PrimaryKeyMissing,
    PrimaryKeyMultiple,
    InvalidIndexIdentity,
    IndexIdentityDuplicate,
    IndexAttributeMissing,
    IndexAttributeDuplicate,
}

impl IssueCode for ResolutionCode {
    fn code(self) -> &'static str {
        match self {
            Self::InvalidEntityIdentity => "metamodel-invalid-entity-identity",
            Self::DuplicateEntityIdentity => "metamodel-duplicate-entity-identity",
            Self::LocalMemberCollision => "metamodel-local-member-collision",
            Self::TemporalMemberReserved => "metamodel-temporal-member-reserved",
            Self::PrimaryKeyMissing => "metamodel-primary-key-missing",
            Self::PrimaryKeyMultiple => "metamodel-primary-key-multiple",
            Self::InvalidIndexIdentity => "metamodel-invalid-index-identity",
            Self::IndexIdentityDuplicate => "metamodel-index-identity-duplicate",
            Self::IndexAttributeMissing => "metamodel-index-attribute-missing",
            Self::IndexAttributeDuplicate => "metamodel-index-attribute-duplicate",
        }
    }
}

type ResolutionIssue = Issue<ResolutionCode>;

/// The member names reserved for As-Of Axis endpoints in every entity.
const RESERVED_TEMPORAL_NAMES: [&str; 4] = ["validStart", "validEnd", "txStart", "txEnd"];

pub(crate) fn resolve(
    declarations: Vec<EntityDeclaration>,
) -> Result<CandidateDomainModel, Vec<ResolutionIssue>> {
    let mut declarations = declarations;
    declarations.sort_by(|left, right| left.identity.cmp(&right.identity));
    let duplicates: Vec<ResolutionIssue> = duplicate_identities(&declarations).collect();
    let (entities, issues) = declarations
        .into_iter()
        .enumerate()
        .map(|(position, declaration)| entity(EntityId(position), declaration))
        .fold(
            (Vec::new(), duplicates),
            |(mut entities, mut issues), resolved| {
                match resolved {
                    Ok(entity) => entities.push(entity),
                    Err(found) => issues.extend(found),
                }
                (entities, issues)
            },
        );
    if issues.is_empty() {
        Ok(CandidateDomainModel::new(model(entities)))
    } else {
        Err(issues)
    }
}

fn duplicate_identities(
    declarations: &[EntityDeclaration],
) -> impl Iterator<Item = ResolutionIssue> {
    let mut seen = HashSet::new();
    declarations
        .iter()
        .filter(move |declaration| !seen.insert(&declaration.identity))
        .map(|declaration| {
            Issue::new(
                ResolutionCode::DuplicateEntityIdentity,
                ModelLocation::Entity(declaration.identity.clone()),
                Vec::new(),
                format!(
                    "two declarations resolve to the entity {}",
                    declaration.identity
                ),
            )
        })
}

/// The entity the declaration resolves to, or every local issue that
/// blocks it. Each fact is derived once and the entity keeps what was checked.
fn entity(
    id: EntityId,
    declaration: EntityDeclaration,
) -> Result<EntityData, Vec<ResolutionIssue>> {
    let identity = &declaration.identity;
    let attributes: Vec<AttributeId> = (0..declaration.attributes.len())
        .map(|position| AttributeId {
            entity: id,
            position,
        })
        .collect();
    let attribute_by_name: HashMap<Name, AttributeId> = declaration
        .attributes
        .iter()
        .map(|attribute| attribute.name.clone())
        .zip(attributes.iter().copied())
        .collect();
    let keys: Vec<AttributeId> = declaration
        .attributes
        .iter()
        .zip(attributes.iter().copied())
        .filter(|(attribute, _)| attribute.primary_key)
        .map(|(_, id)| id)
        .collect();
    let primary_key_index = (!keys.is_empty()).then(|| IndexData {
        name: declaration.primary_key_index_name(),
        attributes: keys.clone(),
        unique: true,
    });
    let derived_component_issues: Vec<ResolutionIssue> = primary_key_index
        .iter()
        .flat_map(|index| repeated_key_components(identity, index, &declaration))
        .collect();
    let authored_from = usize::from(primary_key_index.is_some());
    let (authored, component_issues): (Vec<IndexData>, Vec<Vec<ResolutionIssue>>) = declaration
        .indices
        .iter()
        .map(|index| authored_index(identity, index, &attribute_by_name))
        .unzip();
    let indices: Vec<IndexData> = primary_key_index.into_iter().chain(authored).collect();
    let invalid_identity = (!identity.is_canonical()).then(|| {
        Issue::new(
            ResolutionCode::InvalidEntityIdentity,
            ModelLocation::Entity(identity.clone()),
            Vec::new(),
            format!("{identity} breaks the entity identity grammar"),
        )
    });
    let issues: Vec<ResolutionIssue> = invalid_identity
        .into_iter()
        .chain(member_collisions(&declaration))
        .chain(reserved_members(&declaration))
        .chain(key_issue(&declaration, &keys))
        .chain(invalid_index_names(identity, &declaration.indices))
        .chain(duplicate_index_names(identity, &indices))
        .chain(derived_component_issues)
        .chain(component_issues.into_iter().flatten())
        .collect();
    if !issues.is_empty() {
        return Err(issues);
    }
    let index_by_name = indices
        .iter()
        .enumerate()
        .map(|(position, index)| (index.name.clone(), position))
        .collect();
    Ok(EntityData {
        identity: declaration.identity,
        table: declaration.table,
        declared_persistence: declaration.persistence,
        declared_attributes: declaration.attributes,
        primary_key: <[AttributeId; 1]>::try_from(keys).ok().map(|[key]| key),
        indices,
        authored_from,
        index_by_name,
        attributes,
        attribute_by_name,
    })
}

fn attribute_location(identity: &EntityIdentity, name: &Name) -> ModelLocation {
    ModelLocation::Attribute(identity.clone(), name.clone())
}

fn member_collisions(declaration: &EntityDeclaration) -> impl Iterator<Item = ResolutionIssue> {
    let mut seen = HashSet::new();
    declaration
        .attributes
        .iter()
        .filter(move |attribute| !seen.insert(&attribute.name))
        .map(|attribute| {
            let location = attribute_location(&declaration.identity, &attribute.name);
            Issue::new(
                ResolutionCode::LocalMemberCollision,
                location.clone(),
                vec![location],
                format!("the member name {} is already declared", attribute.name),
            )
        })
}

fn reserved_members(declaration: &EntityDeclaration) -> impl Iterator<Item = ResolutionIssue> {
    declaration
        .attributes
        .iter()
        .filter(|attribute| RESERVED_TEMPORAL_NAMES.contains(&attribute.name.as_ref()))
        .map(|attribute| {
            Issue::new(
                ResolutionCode::TemporalMemberReserved,
                attribute_location(&declaration.identity, &attribute.name),
                Vec::new(),
                format!(
                    "the member name {} is reserved for a temporal endpoint",
                    attribute.name
                ),
            )
        })
}

fn key_issue(declaration: &EntityDeclaration, keys: &[AttributeId]) -> Option<ResolutionIssue> {
    let location = ModelLocation::Entity(declaration.identity.clone());
    match keys.len() {
        0 => Some(Issue::new(
            ResolutionCode::PrimaryKeyMissing,
            location,
            Vec::new(),
            "the entity declares no primary-key attribute".to_owned(),
        )),
        1 => None,
        count => Some(Issue::new(
            ResolutionCode::PrimaryKeyMultiple,
            location,
            keys.iter()
                .map(|key| {
                    attribute_location(
                        &declaration.identity,
                        &declaration.attributes[key.position].name,
                    )
                })
                .collect(),
            format!("{count} primary-key attributes are declared; exactly one is allowed"),
        )),
    }
}

/// An issue for each authored index name that is not a member identifier,
/// once per name.
fn invalid_index_names<'d>(
    identity: &'d EntityIdentity,
    indices: &'d [IndexDeclaration],
) -> impl Iterator<Item = ResolutionIssue> + 'd {
    let mut names = HashSet::new();
    indices
        .iter()
        .filter(|index| !is_member_identifier(&index.name))
        .filter(move |index| names.insert(&index.name))
        .map(move |index| {
            Issue::new(
                ResolutionCode::InvalidIndexIdentity,
                ModelLocation::Index(identity.clone(), index.name.clone()),
                Vec::new(),
                format!("the index name {} is not a member identifier", index.name),
            )
        })
}

fn duplicate_index_names<'d>(
    identity: &'d EntityIdentity,
    indices: &'d [IndexData],
) -> impl Iterator<Item = ResolutionIssue> + 'd {
    let mut names = HashSet::new();
    indices
        .iter()
        .filter(move |index| !names.insert(&index.name))
        .map(move |index| {
            Issue::new(
                ResolutionCode::IndexIdentityDuplicate,
                ModelLocation::Index(identity.clone(), index.name.clone()),
                Vec::new(),
                format!("two indices of this entity bear the name {}", index.name),
            )
        })
}

/// An issue for each key component of the derived index whose name an
/// earlier component already bears.
fn repeated_key_components<'d>(
    identity: &'d EntityIdentity,
    index: &'d IndexData,
    declaration: &'d EntityDeclaration,
) -> impl Iterator<Item = ResolutionIssue> + 'd {
    let location = ModelLocation::Index(identity.clone(), index.name.clone());
    let mut seen = HashSet::new();
    index
        .attributes
        .iter()
        .map(|component| &declaration.attributes[component.position].name)
        .filter(move |name| !seen.insert(*name))
        .map(move |name| repeated_component(identity, location.clone(), name))
}

fn repeated_component(
    identity: &EntityIdentity,
    location: ModelLocation,
    component: &Name,
) -> ResolutionIssue {
    Issue::new(
        ResolutionCode::IndexAttributeDuplicate,
        location,
        vec![attribute_location(identity, component)],
        format!("the attribute {component} occurs more than once in the index"),
    )
}

/// The authored index with the components that resolve, and an issue for
/// each component that names no attribute or repeats one.
fn authored_index(
    identity: &EntityIdentity,
    index: &IndexDeclaration,
    attribute_by_name: &HashMap<Name, AttributeId>,
) -> (IndexData, Vec<ResolutionIssue>) {
    let location = ModelLocation::Index(identity.clone(), index.name.clone());
    let mut seen = HashSet::new();
    let (components, issues): (Vec<Option<AttributeId>>, Vec<Option<ResolutionIssue>>) = index
        .attributes
        .iter()
        .map(|component| match attribute_by_name.get(component) {
            _ if !seen.insert(component) => (
                None,
                Some(repeated_component(identity, location.clone(), component)),
            ),
            Some(&id) => (Some(id), None),
            None => (
                None,
                Some(Issue::new(
                    ResolutionCode::IndexAttributeMissing,
                    location.clone(),
                    vec![attribute_location(identity, component)],
                    format!("the index component {component} names no declared attribute"),
                )),
            ),
        })
        .unzip();
    (
        IndexData {
            name: index.name.clone(),
            attributes: components.into_iter().flatten().collect(),
            unique: index.unique,
        },
        issues.into_iter().flatten().collect(),
    )
}

fn model(entities: Vec<EntityData>) -> Model {
    let by_identity = entities
        .iter()
        .enumerate()
        .map(|(position, entity)| (entity.identity.clone(), EntityId(position)))
        .collect();
    Model {
        entities,
        by_identity,
    }
}

#[cfg(test)]
mod tests;
