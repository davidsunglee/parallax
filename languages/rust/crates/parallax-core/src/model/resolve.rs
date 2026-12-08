//! Foundational resolution: the declarations become one indexed model, or
//! every foundational issue that blocks it.

use std::collections::{HashMap, HashSet};

use super::declaration::{
    AttributeDeclaration, EntityDeclaration, IndexDeclaration, PersistenceMode,
};
use super::domain_model::{
    AsOfAxisData, AttributeId, CandidateDomainModel, EntityData, EntityId, IndexData, Model,
};
use super::family::{EntityReference, Inheritance};
use super::identity::{EntityIdentity, Name, is_member_identifier};
use super::issue::{Issue, IssueCode, ModelLocation};
use super::temporal::{TemporalDimension, Temporality};

#[derive(Debug, Clone, Copy)]
pub(crate) enum ResolutionCode {
    InvalidEntityIdentity,
    DuplicateEntityIdentity,
    UnresolvedEntityReference,
    LocalMemberCollision,
    TemporalMemberReserved,
    PrimaryKeyMissing,
    PrimaryKeyMultiple,
    InvalidIndexIdentity,
    IndexIdentityDuplicate,
    IndexAttributeMissing,
    IndexAttributeNotLocal,
    IndexAttributeDuplicate,
    IndexTemporalAttribute,
}

impl IssueCode for ResolutionCode {
    fn code(self) -> &'static str {
        match self {
            Self::InvalidEntityIdentity => "metamodel-invalid-entity-identity",
            Self::DuplicateEntityIdentity => "metamodel-duplicate-entity-identity",
            Self::UnresolvedEntityReference => "metamodel-unresolved-entity-reference",
            Self::LocalMemberCollision => "metamodel-local-member-collision",
            Self::TemporalMemberReserved => "metamodel-temporal-member-reserved",
            Self::PrimaryKeyMissing => "metamodel-primary-key-missing",
            Self::PrimaryKeyMultiple => "metamodel-primary-key-multiple",
            Self::InvalidIndexIdentity => "metamodel-invalid-index-identity",
            Self::IndexIdentityDuplicate => "metamodel-index-identity-duplicate",
            Self::IndexAttributeMissing => "metamodel-index-attribute-missing",
            Self::IndexAttributeNotLocal => "metamodel-index-attribute-not-local",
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
    let by_identity = declarations.iter().enumerate().rev().fold(
        HashMap::new(),
        |mut by_identity, (position, declaration)| {
            by_identity.insert(declaration.identity.clone(), EntityId(position));
            by_identity
        },
    );
    let (entities, issues, missing) = declarations
        .into_iter()
        .enumerate()
        .map(|(position, declaration)| entity(EntityId(position), declaration, &by_identity))
        .fold(
            (Vec::new(), duplicates, Vec::new()),
            |(mut entities, mut issues, mut missing), resolved| {
                entities.push(resolved.data);
                issues.extend(resolved.issues);
                missing.extend(resolved.missing);
                (entities, issues, missing)
            },
        );
    let model = populated(entities, by_identity);
    let issues: Vec<ResolutionIssue> = issues
        .into_iter()
        .chain(missing.iter().map(|component| component.issue(&model)))
        .collect();
    if issues.is_empty() {
        Ok(CandidateDomainModel::new(model))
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

/// One entity resolved from its own declaration, with what is true of it
/// still its own, the local issues that block it, and the index components
/// it does not declare, which name an inherited attribute or none.
struct Resolved {
    data: EntityData,
    issues: Vec<ResolutionIssue>,
    missing: Vec<MissingComponent>,
}

struct MissingComponent {
    entity: EntityId,
    index: Name,
    component: Name,
}

/// The entity the declaration resolves to and every local issue that
/// blocks it. Each fact is derived once and the entity keeps what was checked.
fn entity(
    id: EntityId,
    declaration: EntityDeclaration,
    by_identity: &HashMap<EntityIdentity, EntityId>,
) -> Resolved {
    let standalone = declaration.inheritance.is_none();
    // A subtype's temporality is its root's, so a profile it declares derives
    // nothing and is the Inheritance Rule Set's to refuse.
    let deriving = if declaration.is_subtype() {
        Temporality::Nontemporal
    } else {
        declaration.temporality.unwrap_or_default()
    };
    let EntityDeclaration {
        identity,
        table,
        persistence,
        temporality,
        attributes: authored,
        indices: authored_indices,
        inheritance,
        misplaced,
    } = declaration;
    let (declared_inheritance, parent_issue) =
        resolved_inheritance(&identity, inheritance, by_identity);
    let authored_count = authored.len();
    let primary_key_index_name =
        EntityDeclaration::primary_key_index_name_for(&identity, table.as_deref());
    let attribute_id = |position| AttributeId {
        entity: id,
        position,
    };
    let (declared_attributes, axes) = with_endpoints(authored, deriving, attribute_id);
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
    let primary_key_index = primary_key_index(primary_key_index_name, &keys, &axes);
    let authored_from = usize::from(primary_key_index.is_some());
    let ResolvedIndices {
        indices,
        index_by_name,
        issues: index_issues,
        missing,
    } = indices(
        &local,
        id,
        primary_key_index,
        &authored_indices,
        &attribute_by_name,
    );
    let issues: Vec<ResolutionIssue> = invalid_identity(&identity)
        .into_iter()
        .chain(parent_issue)
        .chain(member_collisions(&local))
        .chain(reserved_members(&local))
        .chain(standalone.then(|| key_issue(&local, &keys)).flatten())
        .chain(index_issues)
        .collect();
    let version = declared_attributes
        .iter()
        .position(|attribute| attribute.optimistic_locking)
        .map(attribute_id);
    let data = EntityData {
        identity,
        table,
        declared_persistence: persistence,
        declared_temporality: temporality,
        declared_attributes,
        authored_attributes: authored_count,
        declared_as_of_axes: axes.clone(),
        declared_inheritance,
        misplaced,
        indices,
        authored_from,
        index_by_name,
        attributes,
        attribute_by_name,
        primary_key: keys.first().copied(),
        version,
        persistence: persistence.unwrap_or_default(),
        temporality: deriving,
        as_of_axes: axes,
    };
    Resolved {
        data,
        issues,
        missing,
    }
}

/// The derived primary-key index of the entity's own keys, if it declares
/// any: the keys, then each axis end. A read at the present Transaction Time
/// pins its end by equality and bounds the Valid-Time end by a range, so the
/// Transaction-Time end leads.
fn primary_key_index(name: Name, keys: &[AttributeId], axes: &[AsOfAxisData]) -> Option<IndexData> {
    (!keys.is_empty()).then(|| IndexData {
        name,
        attributes: keys
            .iter()
            .copied()
            .chain(axes.iter().rev().map(|axis| axis.end))
            .collect(),
        unique: true,
    })
}

/// The declared position with its parent resolved, or the issue that the
/// parent names no entity.
fn resolved_inheritance(
    owner: &EntityIdentity,
    inheritance: Option<Inheritance<EntityReference>>,
    by_identity: &HashMap<EntityIdentity, EntityId>,
) -> (Option<Inheritance<EntityId>>, Option<ResolutionIssue>) {
    let resolved = inheritance
        .map(|inheritance| {
            inheritance.try_map_parent(|parent| {
                let target = parent.resolve(owner);
                by_identity.get(&target).copied().ok_or(target)
            })
        })
        .transpose();
    match resolved {
        Ok(resolved) => (resolved, None),
        Err(target) => (
            None,
            Some(Issue::new(
                ResolutionCode::UnresolvedEntityReference,
                ModelLocation::Entity(owner.clone()),
                vec![ModelLocation::Entity(target.clone())],
                format!("no declaration resolves to the entity {target}"),
            )),
        ),
    }
}

/// An entity's indices, the derived primary-key index first, with the issues
/// of their structure and the authored components the entity does not
/// declare.
struct ResolvedIndices {
    indices: Vec<IndexData>,
    index_by_name: HashMap<Name, usize>,
    issues: Vec<ResolutionIssue>,
    missing: Vec<MissingComponent>,
}

fn indices(
    local: &Local<'_>,
    entity: EntityId,
    primary_key_index: Option<IndexData>,
    authored: &[IndexDeclaration],
    attribute_by_name: &HashMap<Name, AttributeId>,
) -> ResolvedIndices {
    let derived_issues: Vec<ResolutionIssue> = primary_key_index
        .iter()
        .flat_map(|index| repeated_key_components(local, index))
        .collect();
    let (authored_data, issues, missing) = authored
        .iter()
        .map(|index| authored_index(local, entity, index, attribute_by_name))
        .fold(
            (Vec::new(), derived_issues, Vec::new()),
            |(mut data, mut issues, mut missing), (index, found, absent)| {
                data.push(index);
                issues.extend(found);
                missing.extend(absent);
                (data, issues, missing)
            },
        );
    let indices: Vec<IndexData> = primary_key_index.into_iter().chain(authored_data).collect();
    let issues = invalid_index_names(local.identity, authored)
        .chain(duplicate_index_names(local.identity, &indices))
        .chain(issues)
        .collect();
    ResolvedIndices {
        index_by_name: indices
            .iter()
            .enumerate()
            .map(|(position, index)| (index.name.clone(), position))
            .collect(),
        indices,
        issues,
        missing,
    }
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

/// The authored index with the components that resolve, an issue for each
/// component that repeats one or names an axis endpoint, and each component
/// the entity does not declare.
fn authored_index(
    local: &Local<'_>,
    entity: EntityId,
    index: &IndexDeclaration,
    attribute_by_name: &HashMap<Name, AttributeId>,
) -> (IndexData, Vec<ResolutionIssue>, Vec<MissingComponent>) {
    enum Component {
        Resolved(AttributeId),
        Refused(ResolutionIssue),
        Missing(MissingComponent),
    }
    let location = ModelLocation::Index(local.identity.clone(), index.name.clone());
    let mut seen = HashSet::new();
    let components: Vec<Component> = index
        .attributes
        .iter()
        .map(|component| match attribute_by_name.get(component) {
            _ if !seen.insert(component) => Component::Refused(repeated_component(
                local,
                location.clone(),
                component,
            )),
            Some(&id) if local.is_endpoint(id) => Component::Refused(Issue::new(
                ResolutionCode::IndexTemporalAttribute,
                location.clone(),
                vec![local.attribute_location(component)],
                format!(
                    "the index component {component} is an As-Of Axis endpoint, which no authored index names"
                ),
            )),
            Some(&id) => Component::Resolved(id),
            None => Component::Missing(MissingComponent {
                entity,
                index: index.name.clone(),
                component: component.clone(),
            }),
        })
        .collect();
    let (resolved, issues, missing) = components.into_iter().fold(
        (Vec::new(), Vec::new(), Vec::new()),
        |(mut resolved, mut issues, mut missing), component| {
            match component {
                Component::Resolved(id) => resolved.push(id),
                Component::Refused(issue) => issues.push(issue),
                Component::Missing(component) => missing.push(component),
            }
            (resolved, issues, missing)
        },
    );
    (
        IndexData {
            name: index.name.clone(),
            attributes: resolved,
            unique: index.unique,
        },
        issues,
        missing,
    )
}

impl MissingComponent {
    /// The component's issue: it is inherited, which no index may name, or
    /// it names no attribute the entity has.
    fn issue(&self, model: &Model) -> ResolutionIssue {
        let entity = model.entity(self.entity);
        let (code, message) = if entity.attribute_by_name.contains_key(&self.component) {
            (
                ResolutionCode::IndexAttributeNotLocal,
                format!(
                    "the index component {} is inherited; an index names its own entity's attributes",
                    self.component
                ),
            )
        } else {
            (
                ResolutionCode::IndexAttributeMissing,
                format!(
                    "the index component {} names no declared attribute",
                    self.component
                ),
            )
        };
        Issue::new(
            code,
            ModelLocation::Index(entity.identity.clone(), self.index.clone()),
            vec![ModelLocation::Attribute(
                entity.identity.clone(),
                self.component.clone(),
            )],
            message,
        )
    }
}

/// The model of the entities, each populated parents first with what it has
/// through its ancestry: their attributes before its own, its root's key,
/// version, persistence and temporality. An entity whose ancestry walk
/// revisits an entity, so is on or below a parent cycle, keeps its own.
fn populated(entities: Vec<EntityData>, by_identity: HashMap<EntityIdentity, EntityId>) -> Model {
    let effective: Vec<Effective> = (0..entities.len())
        .map(|position| Effective::of(&entities, &ancestry(&entities, EntityId(position))))
        .collect();
    Model {
        entities: entities
            .into_iter()
            .zip(effective)
            .map(|(data, effective)| effective.apply(data))
            .collect(),
        by_identity,
    }
}

/// The entity's ancestry, root first and ending at the entity, or the entity
/// alone when its walk meets a cycle: a walk longer than the model repeats.
fn ancestry(entities: &[EntityData], id: EntityId) -> Vec<EntityId> {
    let walk: Vec<EntityId> =
        std::iter::successors(Some(id), |&current| entities[current.0].parent())
            .take(entities.len() + 1)
            .collect();
    if walk.len() > entities.len() {
        vec![id]
    } else {
        walk.into_iter().rev().collect()
    }
}

/// What is true of an entity through its ancestry.
struct Effective {
    attributes: Vec<AttributeId>,
    attribute_by_name: HashMap<Name, AttributeId>,
    primary_key: Option<AttributeId>,
    version: Option<AttributeId>,
    persistence: PersistenceMode,
    temporality: Temporality,
    as_of_axes: Vec<AsOfAxisData>,
}

impl Effective {
    /// Read from the entities as their own declarations resolved: the
    /// ancestry's attributes in order, a later name winning the lookup, and
    /// the topmost entity's settings. A root-owned setting a descendant
    /// redeclares therefore reads as its root's.
    fn of(entities: &[EntityData], ancestry: &[EntityId]) -> Self {
        let top = &entities[ancestry[0].0];
        let attributes: Vec<AttributeId> = ancestry
            .iter()
            .flat_map(|&entity| {
                (0..entities[entity.0].declared_attributes.len())
                    .map(move |position| AttributeId { entity, position })
            })
            .collect();
        let declaration = |id: AttributeId| &entities[id.entity.0].declared_attributes[id.position];
        Self {
            attribute_by_name: attributes
                .iter()
                .map(|&id| (declaration(id).name.clone(), id))
                .collect(),
            primary_key: attributes
                .iter()
                .copied()
                .find(|&id| declaration(id).primary_key.is_some()),
            attributes,
            version: top.version,
            persistence: top.persistence,
            temporality: top.temporality,
            as_of_axes: top.as_of_axes.clone(),
        }
    }

    fn apply(self, data: EntityData) -> EntityData {
        EntityData {
            attributes: self.attributes,
            attribute_by_name: self.attribute_by_name,
            primary_key: self.primary_key,
            version: self.version,
            persistence: self.persistence,
            temporality: self.temporality,
            as_of_axes: self.as_of_axes,
            ..data
        }
    }
}

#[cfg(test)]
mod tests;
