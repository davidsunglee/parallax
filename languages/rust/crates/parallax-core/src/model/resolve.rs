//! Foundational resolution: the declarations become one indexed model, or
//! every foundational issue that blocks it.

use std::collections::{HashMap, HashSet};

use super::declaration::{AttributeDeclaration, EntityDeclaration, IndexDeclaration};
use super::domain_model::{
    AsOfAxisData, AttributeId, CandidateDomainModel, EntityData, EntityId, IndexData, Model,
};
use super::identity::{EntityIdentity, Name, is_member_identifier};
use super::issue::{Issue, IssueCode, ModelLocation};
use super::temporal::{TemporalDimension, Temporality};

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
    IndexTemporalAttribute,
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
            Self::IndexTemporalAttribute => "metamodel-index-temporal-attribute",
        }
    }
}

type ResolutionIssue = Issue<ResolutionCode>;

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

/// What one entity's declaration holds once its temporality's endpoints are
/// derived: the authored attributes and then the endpoints.
struct Local<'d> {
    identity: &'d EntityIdentity,
    attributes: &'d [AttributeDeclaration],
    authored: usize,
    axes: &'d [AsOfAxisData],
}

/// The entity the declaration resolves to, or every local issue that
/// blocks it. Each fact is derived once and the entity keeps what was checked.
fn entity(
    id: EntityId,
    declaration: EntityDeclaration,
) -> Result<EntityData, Vec<ResolutionIssue>> {
    let EntityDeclaration {
        identity,
        table,
        persistence,
        temporality,
        attributes: authored,
        indices: authored_indices,
    } = declaration;
    let authored_count = authored.len();
    let primary_key_index_name =
        EntityDeclaration::primary_key_index_name_for(&identity, table.as_deref());
    let attribute_id = |position| AttributeId {
        entity: id,
        position,
    };
    let (declared_attributes, axes) =
        with_endpoints(authored, temporality.unwrap_or_default(), attribute_id);
    let attributes: Vec<AttributeId> = (0..declared_attributes.len()).map(attribute_id).collect();
    let local = Local {
        identity: &identity,
        attributes: &declared_attributes,
        authored: authored_count,
        axes: &axes,
    };
    let attribute_by_name: HashMap<Name, AttributeId> = declared_attributes
        .iter()
        .map(|attribute| attribute.name.clone())
        .zip(attributes.iter().copied())
        .collect();
    let keys: Vec<AttributeId> = declared_attributes
        .iter()
        .zip(attributes.iter().copied())
        .filter(|(attribute, _)| attribute.primary_key.is_some())
        .map(|(_, id)| id)
        .collect();
    // A read at the present Transaction Time pins its end by equality and
    // bounds the Valid-Time end by a range, so the Transaction-Time end leads.
    let axis_ends = axes.iter().rev().map(|axis| axis.end);
    let primary_key_index = (!keys.is_empty()).then(|| IndexData {
        name: primary_key_index_name,
        attributes: keys.iter().copied().chain(axis_ends).collect(),
        unique: true,
    });
    let derived_component_issues: Vec<ResolutionIssue> = primary_key_index
        .iter()
        .flat_map(|index| repeated_key_components(&local, index))
        .collect();
    let authored_from = usize::from(primary_key_index.is_some());
    let (authored_index_data, component_issues): (Vec<IndexData>, Vec<Vec<ResolutionIssue>>) =
        authored_indices
            .iter()
            .map(|index| authored_index(&local, index, &attribute_by_name))
            .unzip();
    let indices: Vec<IndexData> = primary_key_index
        .into_iter()
        .chain(authored_index_data)
        .collect();
    let issues: Vec<ResolutionIssue> = invalid_identity(&identity)
        .into_iter()
        .chain(member_collisions(&local))
        .chain(reserved_members(&local))
        .chain(key_issue(&local, &keys))
        .chain(invalid_index_names(&identity, &authored_indices))
        .chain(duplicate_index_names(&identity, &indices))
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
    let version = declared_attributes
        .iter()
        .position(|attribute| attribute.optimistic_locking)
        .map(attribute_id);
    Ok(EntityData {
        identity,
        table,
        declared_persistence: persistence,
        declared_temporality: temporality,
        declared_attributes,
        authored_attributes: authored_count,
        declared_as_of_axes: axes,
        primary_key: <[AttributeId; 1]>::try_from(keys).ok().map(|[key]| key),
        version,
        indices,
        authored_from,
        index_by_name,
        attributes,
        attribute_by_name,
    })
}

/// The authored attributes followed by the endpoints of each axis the
/// temporality derives, and those axes. Each endpoint takes its id from the
/// position it is appended at.
fn with_endpoints(
    authored: Vec<AttributeDeclaration>,
    temporality: Temporality,
    attribute_id: impl Fn(usize) -> AttributeId,
) -> (Vec<AttributeDeclaration>, Vec<AsOfAxisData>) {
    let mut attributes = authored;
    let mut append = |endpoint: AttributeDeclaration| {
        let id = attribute_id(attributes.len());
        attributes.push(endpoint);
        id
    };
    let axes = temporality
        .dimensions()
        .iter()
        .map(|&dimension| {
            let [start, end] = dimension.endpoint_attributes().map(&mut append);
            AsOfAxisData {
                dimension,
                start,
                end,
            }
        })
        .collect();
    (attributes, axes)
}

fn invalid_identity(identity: &EntityIdentity) -> Option<ResolutionIssue> {
    (!identity.is_canonical()).then(|| {
        Issue::new(
            ResolutionCode::InvalidEntityIdentity,
            ModelLocation::Entity(identity.clone()),
            Vec::new(),
            format!("{identity} breaks the entity identity grammar"),
        )
    })
}

impl Local<'_> {
    fn name(&self, id: AttributeId) -> &Name {
        &self.attributes[id.position].name
    }

    fn attribute_location(&self, name: &Name) -> ModelLocation {
        ModelLocation::Attribute(self.identity.clone(), name.clone())
    }

    fn declares(&self, dimension: TemporalDimension) -> bool {
        self.axes.iter().any(|axis| axis.dimension == dimension)
    }

    fn is_endpoint(&self, id: AttributeId) -> bool {
        id.position >= self.authored
    }
}

fn member_collisions<'d>(local: &'d Local<'d>) -> impl Iterator<Item = ResolutionIssue> + 'd {
    let mut seen = HashSet::new();
    local
        .attributes
        .iter()
        .filter(move |attribute| !seen.insert(&attribute.name))
        .map(|attribute| {
            let location = local.attribute_location(&attribute.name);
            Issue::new(
                ResolutionCode::LocalMemberCollision,
                location.clone(),
                vec![location],
                format!("the member name {} is already declared", attribute.name),
            )
        })
}

/// An issue for each authored attribute that bears an endpoint name, related
/// to the axis of the name's dimension when the entity declares it.
fn reserved_members<'d>(local: &'d Local<'d>) -> impl Iterator<Item = ResolutionIssue> + 'd {
    local.attributes[..local.authored]
        .iter()
        .filter_map(|attribute| {
            TemporalDimension::reserving(&attribute.name).map(|dimension| (attribute, dimension))
        })
        .map(|(attribute, dimension)| {
            let related = local
                .declares(dimension)
                .then(|| ModelLocation::AsOfAxis(local.identity.clone(), dimension));
            Issue::new(
                ResolutionCode::TemporalMemberReserved,
                local.attribute_location(&attribute.name),
                related.into_iter().collect(),
                format!(
                    "the member name {} is reserved for a temporal endpoint",
                    attribute.name
                ),
            )
        })
}

fn key_issue(local: &Local<'_>, keys: &[AttributeId]) -> Option<ResolutionIssue> {
    let location = ModelLocation::Entity(local.identity.clone());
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
                .map(|&key| local.attribute_location(local.name(key)))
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
    local: &'d Local<'d>,
    index: &'d IndexData,
) -> impl Iterator<Item = ResolutionIssue> + 'd {
    let location = ModelLocation::Index(local.identity.clone(), index.name.clone());
    let mut seen = HashSet::new();
    index
        .attributes
        .iter()
        .map(|&component| local.name(component))
        .filter(move |name| !seen.insert(*name))
        .map(move |name| repeated_component(local, location.clone(), name))
}

fn repeated_component(
    local: &Local<'_>,
    location: ModelLocation,
    component: &Name,
) -> ResolutionIssue {
    Issue::new(
        ResolutionCode::IndexAttributeDuplicate,
        location,
        vec![local.attribute_location(component)],
        format!("the attribute {component} occurs more than once in the index"),
    )
}

/// The authored index with the components that resolve, and an issue for
/// each component that names no attribute, repeats one, or names an axis
/// endpoint.
fn authored_index(
    local: &Local<'_>,
    index: &IndexDeclaration,
    attribute_by_name: &HashMap<Name, AttributeId>,
) -> (IndexData, Vec<ResolutionIssue>) {
    let location = ModelLocation::Index(local.identity.clone(), index.name.clone());
    let issue = |code, component: &Name, message: String| {
        Issue::new(
            code,
            location.clone(),
            vec![local.attribute_location(component)],
            message,
        )
    };
    let mut seen = HashSet::new();
    let (components, issues): (Vec<Option<AttributeId>>, Vec<Option<ResolutionIssue>>) = index
        .attributes
        .iter()
        .map(|component| match attribute_by_name.get(component) {
            _ if !seen.insert(component) => (
                None,
                Some(repeated_component(local, location.clone(), component)),
            ),
            Some(&id) if local.is_endpoint(id) => (
                None,
                Some(issue(
                    ResolutionCode::IndexTemporalAttribute,
                    component,
                    format!(
                        "the index component {component} is an As-Of Axis endpoint, which no authored index names"
                    ),
                )),
            ),
            Some(&id) => (Some(id), None),
            None => (
                None,
                Some(issue(
                    ResolutionCode::IndexAttributeMissing,
                    component,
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
