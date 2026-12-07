//! Foundational resolution: the declarations become one indexed model, or
//! every foundational issue that blocks it.

use std::collections::{HashMap, HashSet};

use super::declaration::{EntityDeclaration, IndexDeclaration};
use super::domain_model::{
    AttributeId, CandidateDomainModel, EntityData, EntityId, IndexData, Model,
};
use super::identity::{EntityIdentity, Name};
use super::issue::{Issue, IssueCode, ModelLocation};

#[derive(Debug, Clone, Copy)]
pub(crate) enum ResolutionCode {
    InvalidEntityIdentity,
    DuplicateEntityIdentity,
    LocalMemberCollision,
    TemporalMemberReserved,
    PrimaryKeyMissing,
    PrimaryKeyMultiple,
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
    let issues: Vec<ResolutionIssue> = duplicate_identities(&declarations)
        .chain(declarations.iter().flat_map(local_issues))
        .collect();
    if issues.is_empty() {
        Ok(CandidateDomainModel::new(model(declarations)))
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

fn local_issues(declaration: &EntityDeclaration) -> Vec<ResolutionIssue> {
    let identity = &declaration.identity;
    let invalid_identity = (!identity.is_canonical()).then(|| {
        Issue::new(
            ResolutionCode::InvalidEntityIdentity,
            ModelLocation::Entity(identity.clone()),
            Vec::new(),
            format!("{identity} breaks the entity identity grammar"),
        )
    });
    invalid_identity
        .into_iter()
        .chain(member_collisions(declaration))
        .chain(reserved_members(declaration))
        .chain(key_issues(declaration))
        .chain(index_issues(declaration))
        .collect()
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

fn key_issues(declaration: &EntityDeclaration) -> Option<ResolutionIssue> {
    let keys: Vec<ModelLocation> = declaration
        .attributes
        .iter()
        .filter(|attribute| attribute.primary_key)
        .map(|attribute| attribute_location(&declaration.identity, &attribute.name))
        .collect();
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
            keys,
            format!("{count} primary-key attributes are declared; exactly one is allowed"),
        )),
    }
}

fn index_issues(declaration: &EntityDeclaration) -> Vec<ResolutionIssue> {
    let identity = &declaration.identity;
    let declared: HashSet<&Name> = declaration
        .attributes
        .iter()
        .map(|attribute| &attribute.name)
        .collect();
    let indices: Vec<IndexDeclaration> = declaration
        .primary_key_index()
        .into_iter()
        .chain(declaration.indices.iter().cloned())
        .collect();
    let mut names = HashSet::new();
    let duplicates = indices
        .iter()
        .filter(|index| !names.insert(&index.name))
        .map(|index| {
            Issue::new(
                ResolutionCode::IndexIdentityDuplicate,
                ModelLocation::Index(identity.clone(), index.name.clone()),
                Vec::new(),
                format!("two indices of this entity bear the name {}", index.name),
            )
        });
    let declared = &declared;
    let components = indices.iter().flat_map(|index| {
        let location = ModelLocation::Index(identity.clone(), index.name.clone());
        let mut seen = HashSet::new();
        index.attributes.iter().filter_map(move |component| {
            let related = vec![attribute_location(identity, component)];
            if !seen.insert(component) {
                Some(Issue::new(
                    ResolutionCode::IndexAttributeDuplicate,
                    location.clone(),
                    related,
                    format!("the attribute {component} occurs more than once in the index"),
                ))
            } else if declared.contains(component) {
                None
            } else {
                Some(Issue::new(
                    ResolutionCode::IndexAttributeMissing,
                    location.clone(),
                    related,
                    format!("the index component {component} names no declared attribute"),
                ))
            }
        })
    });
    duplicates.chain(components).collect()
}

fn model(declarations: Vec<EntityDeclaration>) -> Model {
    let mut declarations = declarations;
    declarations.sort_by(|left, right| left.identity.cmp(&right.identity));
    let entities: Vec<EntityData> = declarations
        .into_iter()
        .enumerate()
        .map(|(position, declaration)| entity(EntityId(position), declaration))
        .collect();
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

fn entity(id: EntityId, declaration: EntityDeclaration) -> EntityData {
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
    let index = |index: IndexDeclaration| IndexData {
        attributes: index
            .attributes
            .iter()
            .filter_map(|name| attribute_by_name.get(name).copied())
            .collect(),
        name: index.name,
        unique: index.unique,
    };
    let primary_key_index = declaration.primary_key_index().map(index);
    let authored_indices = declaration.indices.into_iter().map(index).collect();
    let primary_key = declaration
        .attributes
        .iter()
        .zip(attributes.iter().copied())
        .find_map(|(attribute, id)| attribute.primary_key.then_some(id));
    EntityData {
        identity: declaration.identity,
        table: declaration.table,
        declared_persistence: declaration.persistence,
        declared_attributes: declaration.attributes,
        primary_key_index,
        authored_indices,
        attributes,
        attribute_by_name,
        primary_key,
    }
}
