//! Foundational resolution: the declarations become one indexed model, or
//! every foundational issue that blocks it.

use std::collections::{HashMap, HashSet};

use super::declaration::{
    AttributeDeclaration, EntityDeclaration, IndexDeclaration, PersistenceMode,
};
use super::domain_model::{
    AsOfAxisData, AttributeId, CandidateDomainModel, EntityData, EntityId, IndexData, JoinData,
    JoinSource, Model, OccurrenceData, OrderData, RelationshipData, RelationshipForm,
    RelationshipId, ShapeData, ValueObjectId,
};
use super::family::{EntityReference, Inheritance};
use super::identity::{EntityIdentity, Name, is_member_identifier};
use super::issue::{Issue, ModelLocation, issue_codes};
use super::relationship::{DeclaredForm, OrderDeclaration, RelationshipDeclaration};
use super::temporal::{TemporalDimension, Temporality};
use super::value_object::ValueObjectOccurrence;

mod value_objects;

issue_codes! {
    pub(crate) enum ResolutionCode {
        InvalidEntityIdentity => "metamodel-invalid-entity-identity",
        DuplicateEntityIdentity => "metamodel-duplicate-entity-identity",
        UnresolvedEntityReference => "metamodel-unresolved-entity-reference",
        EntityReferenceNotExpressible => "metamodel-entity-reference-not-expressible",
        UnresolvedAttributeReference => "metamodel-unresolved-attribute-reference",
        UnresolvedRelationshipReference => "metamodel-unresolved-relationship-reference",
        LocalMemberCollision => "metamodel-local-member-collision",
        TemporalMemberReserved => "metamodel-temporal-member-reserved",
        PrimaryKeyMissing => "metamodel-primary-key-missing",
        PrimaryKeyMultiple => "metamodel-primary-key-multiple",
        InvalidIndexIdentity => "metamodel-invalid-index-identity",
        IndexIdentityDuplicate => "metamodel-index-identity-duplicate",
        IndexEmpty => "metamodel-index-empty",
        IndexAttributeMissing => "metamodel-index-attribute-missing",
        IndexAttributeNotLocal => "metamodel-index-attribute-not-local",
        IndexAttributeDuplicate => "metamodel-index-attribute-duplicate",
        IndexTemporalAttribute => "metamodel-index-temporal-attribute",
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
    let (entities, issues, missing, relationships, occurrences) = declarations
        .into_iter()
        .enumerate()
        .map(|(position, declaration)| entity(EntityId(position), declaration, &by_identity))
        .fold(
            (Vec::new(), duplicates, Vec::new(), Vec::new(), Vec::new()),
            |(mut entities, mut issues, mut missing, mut relationships, mut occurrences),
             resolved| {
                entities.push(resolved.data);
                issues.extend(resolved.issues);
                missing.extend(resolved.missing);
                relationships.push(resolved.relationships);
                occurrences.push(resolved.value_objects);
                (entities, issues, missing, relationships, occurrences)
            },
        );
    let (shapes, occurrences) = value_objects::interned(occurrences);
    let entities: Vec<EntityData> = entities
        .into_iter()
        .zip(occurrences)
        .enumerate()
        .map(|(position, (entity, occurrences))| {
            with_value_objects(entity, EntityId(position), occurrences)
        })
        .collect();
    let shape_issues: Vec<ResolutionIssue> = entities
        .iter()
        .flat_map(|entity| value_objects::collisions_in(entity, &shapes))
        .collect();
    let mut model = populated(entities, by_identity, shapes);
    let (resolved, relationship_issues) = resolved_relationships(&model, &relationships);
    let issues: Vec<ResolutionIssue> = issues
        .into_iter()
        .chain(shape_issues)
        .chain(missing.iter().map(|component| component.issue(&model)))
        .chain(relationship_issues)
        .collect();
    if issues.is_empty() {
        model
            .entities
            .iter_mut()
            .zip(resolved)
            .for_each(|(entity, relationships)| entity.declared_relationships = relationships);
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
    relationships: &'d [RelationshipDeclaration],
    value_objects: &'d [ValueObjectOccurrence],
    axes: &'d [AsOfAxisData],
    /// The keys of an entity outside a family, which alone judges its own.
    standalone_keys: Option<&'d [AttributeId]>,
}

/// One entity resolved from its own declaration, with what is true of it
/// still its own, the local issues that block it, the index components it
/// does not declare, which name an inherited attribute or none, its
/// relationships, whose references resolve once every entity is populated,
/// and its value objects, whose shapes are declared once across the model.
struct Resolved {
    data: EntityData,
    issues: Vec<ResolutionIssue>,
    missing: Vec<MissingComponent>,
    relationships: Vec<RelationshipDeclaration>,
    value_objects: Vec<ValueObjectOccurrence>,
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
    // A profile a subtype declares is the Inheritance Rule Set's to refuse.
    let deriving = declaration.deriving_temporality();
    let EntityDeclaration {
        identity,
        table,
        persistence,
        temporality,
        layout,
        attributes: authored,
        relationships,
        indices: authored_indices,
        value_objects,
        inheritance,
        misplaced,
    } = declaration;
    let (declared_inheritance, parent_issue) =
        resolved_inheritance(&identity, inheritance, by_identity);
    let authored_count = authored.len();
    let attribute_id = |position| AttributeId {
        entity: id,
        position,
    };
    let (declared_attributes, axes) = with_endpoints(authored, deriving, attribute_id);
    let (attributes, attribute_by_name) = positions(
        &declared_attributes,
        |attribute| &attribute.name,
        attribute_id,
    );
    let keys: Vec<AttributeId> = attributes
        .iter()
        .copied()
        .filter(|key| declared_attributes[key.position].primary_key.is_some())
        .collect();
    let local = Local {
        identity: &identity,
        attributes: &declared_attributes,
        authored: authored_count,
        relationships: &relationships,
        value_objects: &value_objects,
        axes: &axes,
        standalone_keys: standalone.then_some(keys.as_slice()),
    };
    let primary_key_index = primary_key_index(
        EntityDeclaration::primary_key_index_name_for(&identity, table.as_deref()),
        &keys,
        &axes,
    );
    let authored_from = usize::from(primary_key_index.is_some());
    let resolved = indices(
        &local,
        id,
        primary_key_index,
        &authored_indices,
        &attribute_by_name,
    );
    let issues = local_issues(&local, parent_issue, resolved.issues);
    let version = declared_attributes
        .iter()
        .position(|attribute| attribute.optimistic_locking)
        .map(attribute_id);
    let (relationship_ids, relationship_by_name) = relationship_positions(id, &relationships);
    let data = EntityData {
        identity,
        table,
        declared_persistence: persistence,
        declared_temporality: temporality,
        declared_layout: layout,
        declared_attributes,
        authored_attributes: authored_count,
        declared_as_of_axes: axes,
        declared_relationships: Vec::new(),
        declared_value_objects: Vec::new(),
        declared_inheritance,
        misplaced,
        indices: resolved.indices,
        authored_from,
        index_by_name: resolved.index_by_name,
        attributes,
        attribute_by_name,
        relationships: relationship_ids,
        relationship_by_name,
        value_objects: Vec::new(),
        value_object_by_name: HashMap::new(),
        primary_key: keys.first().copied(),
        version,
        persistence: persistence.unwrap_or_default(),
        temporality: deriving,
        root: id,
    };
    Resolved {
        data,
        issues,
        missing: resolved.missing,
        relationships,
        value_objects,
    }
}

fn relationship_positions(
    id: EntityId,
    relationships: &[RelationshipDeclaration],
) -> (Vec<RelationshipId>, HashMap<Name, RelationshipId>) {
    positions(
        relationships,
        |relationship| &relationship.name,
        |position| RelationshipId {
            entity: id,
            position,
        },
    )
}

/// The entity with its value object occurrences, each naming its shape.
fn with_value_objects(
    entity: EntityData,
    id: EntityId,
    occurrences: Vec<OccurrenceData>,
) -> EntityData {
    let (value_objects, value_object_by_name) = positions(
        &occurrences,
        |occurrence| &occurrence.name,
        |position| ValueObjectId {
            entity: id,
            position,
        },
    );
    EntityData {
        declared_value_objects: occurrences,
        value_objects,
        value_object_by_name,
        ..entity
    }
}

/// Every local issue: the identity, the parent reference, member names, the
/// keys of an entity outside a family, then the indices.
fn local_issues(
    local: &Local<'_>,
    parent: Option<ResolutionIssue>,
    index_issues: Vec<ResolutionIssue>,
) -> Vec<ResolutionIssue> {
    invalid_identity(local.identity)
        .into_iter()
        .chain(parent)
        .chain(member_collisions(local))
        .chain(reserved_members(local))
        .chain(
            local
                .standalone_keys
                .and_then(|keys| key_issue(local, keys)),
        )
        .chain(index_issues)
        .collect()
}

/// The id of each member in declaration order, and the ids by name, the last
/// member of a name winning: a repeated name is a collision resolution
/// reports.
fn positions<T, I: Copy>(
    members: &[T],
    name: impl Fn(&T) -> &Name,
    id: impl Fn(usize) -> I,
) -> (Vec<I>, HashMap<Name, I>) {
    let ids: Vec<I> = (0..members.len()).map(id).collect();
    let by_name = members
        .iter()
        .map(|member| name(member).clone())
        .zip(ids.iter().copied())
        .collect();
    (ids, by_name)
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

/// The declared position with its parent resolved, and the issue that
/// refuses the parent reference, if any.
fn resolved_inheritance(
    owner: &EntityIdentity,
    inheritance: Option<Inheritance<EntityReference>>,
    by_identity: &HashMap<EntityIdentity, EntityId>,
) -> (Option<Inheritance<EntityId>>, Option<ResolutionIssue>) {
    let location = ModelLocation::Entity(owner.clone());
    let (parent, refusal) = inheritance
        .as_ref()
        .and_then(Inheritance::parent)
        .map_or((None, None), |parent| {
            referenced_entity(owner, parent, &location, by_identity)
        });
    let resolved =
        inheritance.and_then(|inheritance| inheritance.try_map_parent(|_| parent.ok_or(())).ok());
    (resolved, refusal)
}

/// The entity a reference that `owner` declares at `location` names, and the
/// issue that refuses the reference, if any. A reference that names no
/// declaration resolves to nothing. One from a namespaced entity to an
/// ownerless one resolves, but no descriptor can spell it: a bare name is
/// relative to the owner's namespace, and a qualified one carries a namespace.
fn referenced_entity(
    owner: &EntityIdentity,
    reference: &EntityReference,
    location: &ModelLocation,
    by_identity: &HashMap<EntityIdentity, EntityId>,
) -> (Option<EntityId>, Option<ResolutionIssue>) {
    let target = reference.resolve(owner);
    let refusal = |code, message: String| {
        Some(Issue::new(
            code,
            location.clone(),
            vec![ModelLocation::Entity(target.clone())],
            message,
        ))
    };
    match by_identity.get(&target) {
        None => (
            None,
            refusal(
                ResolutionCode::UnresolvedEntityReference,
                format!("no declaration resolves to the entity {target}"),
            ),
        ),
        Some(&id) if owner.namespace().is_some() && target.namespace().is_none() => (
            Some(id),
            refusal(
                ResolutionCode::EntityReferenceNotExpressible,
                format!(
                    "a descriptor has no spelling for the ownerless entity {target} from the namespaced entity {owner}"
                ),
            ),
        ),
        Some(&id) => (Some(id), None),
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

    fn relationship_location(&self, name: &Name) -> ModelLocation {
        ModelLocation::Relationship(self.identity.clone(), name.clone())
    }

    fn value_object_location(&self, name: &Name) -> ModelLocation {
        ModelLocation::ValueObject(self.identity.clone(), vec![name.clone()])
    }

    /// Every member the declaration holds, with its location: attributes,
    /// the endpoints its temporality derives among them, then relationships,
    /// then value object occurrences, which share one namespace.
    fn members(&self) -> impl Iterator<Item = (&Name, ModelLocation)> {
        self.members_from(self.attributes)
    }

    /// The members the declaration authored: its members less the endpoints.
    fn authored_members(&self) -> impl Iterator<Item = (&Name, ModelLocation)> {
        self.members_from(&self.attributes[..self.authored])
    }

    fn members_from<'s>(
        &'s self,
        attributes: &'s [AttributeDeclaration],
    ) -> impl Iterator<Item = (&'s Name, ModelLocation)> {
        attributes
            .iter()
            .map(|attribute| (&attribute.name, self.attribute_location(&attribute.name)))
            .chain(self.relationships.iter().map(|relationship| {
                (
                    &relationship.name,
                    self.relationship_location(&relationship.name),
                )
            }))
            .chain(self.value_objects.iter().map(|occurrence| {
                (
                    &occurrence.name,
                    self.value_object_location(&occurrence.name),
                )
            }))
    }

    fn declares(&self, dimension: TemporalDimension) -> bool {
        self.axes.iter().any(|axis| axis.dimension == dimension)
    }

    fn is_endpoint(&self, id: AttributeId) -> bool {
        id.position >= self.authored
    }
}

/// An issue for each member whose name an earlier member bears, related to
/// the first member of that name.
fn member_collisions<'d>(local: &'d Local<'d>) -> impl Iterator<Item = ResolutionIssue> + 'd {
    collisions(local.members())
}

/// An issue for each of the members, which share one namespace, whose name
/// an earlier one bears, related to the first member of that name.
fn collisions<'n>(
    members: impl Iterator<Item = (&'n Name, ModelLocation)>,
) -> impl Iterator<Item = ResolutionIssue> {
    let mut first: HashMap<&Name, ModelLocation> = HashMap::new();
    members.filter_map(move |(name, location)| match first.get(name) {
        None => {
            first.insert(name, location);
            None
        }
        Some(declared) => Some(Issue::new(
            ResolutionCode::LocalMemberCollision,
            location,
            vec![declared.clone()],
            format!("the member name {name} is already declared"),
        )),
    })
}

/// An issue for each authored member that bears an endpoint name, related to
/// the axis of the name's dimension when the entity declares it.
fn reserved_members<'d>(local: &'d Local<'d>) -> impl Iterator<Item = ResolutionIssue> + 'd {
    local
        .authored_members()
        .filter_map(|(name, location)| {
            TemporalDimension::reserving(name).map(|dimension| (name, location, dimension))
        })
        .map(|(name, location, dimension)| {
            let related = local
                .declares(dimension)
                .then(|| ModelLocation::AsOfAxis(local.identity.clone(), dimension));
            Issue::new(
                ResolutionCode::TemporalMemberReserved,
                location,
                related.into_iter().collect(),
                format!("the member name {name} is reserved for a temporal endpoint"),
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
    let empty = index.attributes.is_empty().then(|| {
        Issue::new(
            ResolutionCode::IndexEmpty,
            location.clone(),
            Vec::new(),
            "the index names no attribute".to_owned(),
        )
    });
    let (resolved, issues, missing) = components.into_iter().fold(
        (
            Vec::new(),
            empty.into_iter().collect::<Vec<_>>(),
            Vec::new(),
        ),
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
    /// it names no attribute the entity has. The entity's populated
    /// membership answers an inherited name; only a name it lacks walks
    /// every declaration of each ancestor.
    fn issue(&self, model: &Model) -> ResolutionIssue {
        let entity = model.entity(self.entity);
        let is_inherited = entity.attribute_by_name.contains_key(&self.component)
            || inherited(model, self.entity, &self.component).is_some();
        let (code, message) = if is_inherited {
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

/// The attribute an ancestor of the entity declares under the name. Every
/// declaration bearing an ancestor's identity is asked, so the answer does not
/// depend on which of two declarations of one identity resolution kept. An
/// entity whose parent links meet a cycle inherits nothing, as population
/// left it only its own members and its own root.
fn inherited(model: &Model, entity: EntityId, name: &str) -> Option<AttributeId> {
    let data = model.entity(entity);
    if data.parent().is_some() && data.root == entity {
        return None;
    }
    let mut asked: HashSet<EntityId> = HashSet::new();
    let mut pending: Vec<EntityId> = vec![entity];
    while let Some(current) = pending.pop() {
        let ancestors: Vec<EntityId> = model
            .entity(current)
            .parent()
            .filter(|&parent| asked.insert(parent))
            .map_or_else(Vec::new, |parent| bearers(model, parent).collect());
        if let Some(found) = ancestors
            .iter()
            .find_map(|&ancestor| declared_attribute(model, ancestor, name))
        {
            return Some(found);
        }
        pending.extend(ancestors);
    }
    None
}

fn declared_attribute(model: &Model, entity: EntityId, name: &str) -> Option<AttributeId> {
    model
        .entity(entity)
        .declared_attributes
        .iter()
        .position(|attribute| attribute.name == name)
        .map(|position| AttributeId { entity, position })
}

/// The entity a resolved reference names and every later entity of its
/// identity: a reference resolves to the first, and entities are in identity
/// order.
fn bearers(model: &Model, first: EntityId) -> impl Iterator<Item = EntityId> + '_ {
    let identity = &model.entity(first).identity;
    (first.0..model.entities.len())
        .take_while(move |&position| &model.entities[position].identity == identity)
        .map(EntityId)
}

/// The attribute the entity has under the name, its own or inherited, asked
/// of every declaration bearing its identity.
fn applicable_attribute(model: &Model, entity: EntityId, name: &str) -> Option<AttributeId> {
    bearers(model, entity).find_map(|bearer| {
        model
            .entity(bearer)
            .attribute_by_name
            .get(name)
            .copied()
            .or_else(|| inherited(model, bearer, name))
    })
}

/// Each entity's relationships with their references resolved, and the
/// issue of every reference that does not resolve. A relationship with such
/// an issue is left out, and resolution refuses the model.
fn resolved_relationships(
    model: &Model,
    declared: &[Vec<RelationshipDeclaration>],
) -> (Vec<Vec<RelationshipData>>, Vec<ResolutionIssue>) {
    declared
        .iter()
        .enumerate()
        .map(|(position, relationships)| {
            relationships
                .iter()
                .map(|relationship| {
                    References {
                        model,
                        declared,
                        owner: EntityId(position),
                        location: ModelLocation::Relationship(
                            model.entities[position].identity.clone(),
                            relationship.name.clone(),
                        ),
                    }
                    .resolve(relationship)
                })
                .fold((Vec::new(), Vec::new()), gather)
        })
        .fold(
            (Vec::new(), Vec::new()),
            |(mut entities, mut issues), (relationships, found)| {
                entities.push(relationships);
                issues.extend(found);
                (entities, issues)
            },
        )
}

fn gather<T>(
    (mut values, mut issues): (Vec<T>, Vec<ResolutionIssue>),
    resolved: Result<T, Vec<ResolutionIssue>>,
) -> (Vec<T>, Vec<ResolutionIssue>) {
    match resolved {
        Ok(value) => values.push(value),
        Err(found) => issues.extend(found),
    }
    (values, issues)
}

/// What resolving one relationship's references reads: the populated model,
/// every entity's declared relationships, and the relationship's owner and
/// location.
struct References<'r> {
    model: &'r Model,
    declared: &'r [Vec<RelationshipDeclaration>],
    owner: EntityId,
    location: ModelLocation,
}

impl References<'_> {
    fn resolve(
        &self,
        relationship: &RelationshipDeclaration,
    ) -> Result<RelationshipData, Vec<ResolutionIssue>> {
        let owner = self.model.entity(self.owner);
        let named = match &relationship.form {
            DeclaredForm::Defining { target, .. } => target,
            DeclaredForm::Reverse { entity, .. } => entity,
        };
        let (reached, reference) = referenced_entity(
            &owner.identity,
            named,
            &self.location,
            &self.model.by_identity,
        );
        let Some(reached) = reached else {
            return Err(reference.into_iter().collect());
        };
        let mut misses = Misses::default();
        let form = match &relationship.form {
            DeclaredForm::Defining {
                cardinality,
                source,
                target_attribute,
                dependent,
                ..
            } => misses
                .attribute(self, reached, target_attribute)
                .map(|target| RelationshipForm::Defining {
                    cardinality: *cardinality,
                    join: JoinData {
                        source: owner.attribute_by_name.get(source.as_ref()).map_or_else(
                            || JoinSource::Unresolved(source.clone()),
                            |&id| JoinSource::Attribute(id),
                        ),
                        target_entity: reached,
                        target,
                    },
                    dependent: *dependent,
                }),
            DeclaredForm::Reverse { relationship, .. } => self
                .peer(reached, relationship, &mut misses)
                .map(|reverse_of| RelationshipForm::Reverse { reverse_of }),
        };
        let order_by: Vec<Option<OrderData>> = relationship
            .order_by
            .iter()
            .map(|term| misses.order(self, reached, term))
            .collect();
        let issues: Vec<ResolutionIssue> = reference.into_iter().chain(misses.issues).collect();
        match (form, order_by.into_iter().collect::<Option<Vec<_>>>()) {
            (Some(form), Some(order_by)) if issues.is_empty() => Ok(RelationshipData {
                name: relationship.name.clone(),
                form,
                order_by,
            }),
            _ => Err(issues),
        }
    }

    /// The relationship the peer entity declares under the name, asked of
    /// every declaration bearing its identity.
    fn peer(&self, peer: EntityId, name: &Name, misses: &mut Misses) -> Option<RelationshipId> {
        let found = bearers(self.model, peer).find_map(|bearer| {
            self.declared[bearer.0]
                .iter()
                .position(|relationship| &relationship.name == name)
                .map(|position| RelationshipId {
                    entity: bearer,
                    position,
                })
        });
        if found.is_none() {
            let peer = &self.model.entity(peer).identity;
            misses.issues.push(Issue::new(
                ResolutionCode::UnresolvedRelationshipReference,
                self.location.clone(),
                vec![ModelLocation::Relationship(peer.clone(), name.clone())],
                format!("the entity {peer} declares no relationship {name}"),
            ));
        }
        found
    }
}

/// The attribute references of one relationship that resolve to nothing,
/// each name reported once however many references reach it.
#[derive(Default)]
struct Misses {
    reported: HashSet<Name>,
    issues: Vec<ResolutionIssue>,
}

impl Misses {
    fn attribute(
        &mut self,
        references: &References<'_>,
        entity: EntityId,
        name: &Name,
    ) -> Option<AttributeId> {
        let found = applicable_attribute(references.model, entity, name);
        if found.is_none() && self.reported.insert(name.clone()) {
            let entity = &references.model.entity(entity).identity;
            self.issues.push(Issue::new(
                ResolutionCode::UnresolvedAttributeReference,
                references.location.clone(),
                vec![ModelLocation::Attribute(entity.clone(), name.clone())],
                format!("the entity {entity} has no attribute {name}"),
            ));
        }
        found
    }

    fn order(
        &mut self,
        references: &References<'_>,
        entity: EntityId,
        term: &OrderDeclaration,
    ) -> Option<OrderData> {
        self.attribute(references, entity, &term.attribute)
            .map(|attribute| OrderData {
                attribute,
                direction: term.direction,
                nulls: term.nulls,
            })
    }
}

/// The model of the entities, each subtype populated after its parent with
/// what it has through its ancestry: its parent's members before its own,
/// and its root's key, version, persistence, temporality and axes. An entity
/// outside a family, a root, and an entity whose parent links meet a cycle
/// keep their own.
fn populated(
    entities: Vec<EntityData>,
    by_identity: HashMap<EntityIdentity, EntityId>,
    shapes: Vec<ShapeData>,
) -> Model {
    let subtypes: Vec<(EntityId, EntityId)> = rooted_ancestry_order(&entities)
        .into_iter()
        .filter_map(|id| entities[id.0].parent().map(|parent| (id, parent)))
        .collect();
    let mut entities = entities;
    for (id, parent) in subtypes {
        let membership = Membership::inherited(&entities[parent.0], &entities[id.0]);
        membership.apply(&mut entities[id.0]);
    }
    Model {
        entities,
        by_identity,
        shapes,
    }
}

/// Every entity whose parent links end at a root, each after its ancestors.
/// A parent link is followed into every declaration bearing the parent's
/// identity, so whether an entity meets a cycle does not depend on which of
/// two declarations of one identity resolution kept. A descriptor bounds no
/// ancestry depth, so the order grows from the roots instead of recursing.
fn rooted_ancestry_order(entities: &[EntityData]) -> Vec<EntityId> {
    let ids = || (0..entities.len()).map(EntityId);
    // Per identity: its declarations not yet rooted, and the subtypes whose
    // parent bears it, released once the count reaches zero.
    let mut waiting = ids().fold(
        HashMap::<&EntityIdentity, (usize, Vec<EntityId>)>::new(),
        |mut waiting, id| {
            let entity = &entities[id.0];
            waiting.entry(&entity.identity).or_default().0 += 1;
            if let Some(parent) = entity.parent() {
                waiting
                    .entry(&entities[parent.0].identity)
                    .or_default()
                    .1
                    .push(id);
            }
            waiting
        },
    );
    let mut ready: Vec<EntityId> = ids()
        .filter(|&id| entities[id.0].parent().is_none())
        .collect();
    let mut order = Vec::with_capacity(entities.len());
    while let Some(id) = ready.pop() {
        order.push(id);
        let (unrooted, children) = waiting.entry(&entities[id.0].identity).or_default();
        *unrooted -= 1;
        if *unrooted == 0 {
            ready.append(children);
        }
    }
    order
}

/// What a subtype has through its parent, whose own membership is already
/// populated.
struct Membership {
    attributes: Vec<AttributeId>,
    attribute_by_name: HashMap<Name, AttributeId>,
    relationships: Vec<RelationshipId>,
    relationship_by_name: HashMap<Name, RelationshipId>,
    value_objects: Vec<ValueObjectId>,
    value_object_by_name: HashMap<Name, ValueObjectId>,
    primary_key: Option<AttributeId>,
    version: Option<AttributeId>,
    persistence: PersistenceMode,
    temporality: Temporality,
    root: EntityId,
}

impl Membership {
    /// The parent's members and then the subtype's own,
    /// a subtype's name winning the lookup, and the parent's root-owned settings, which are
    /// its root's. A root-owned setting the subtype redeclares therefore
    /// reads as its root's.
    fn inherited(parent: &EntityData, own: &EntityData) -> Self {
        Self {
            attributes: parent
                .attributes
                .iter()
                .chain(&own.attributes)
                .copied()
                .collect(),
            attribute_by_name: parent
                .attribute_by_name
                .iter()
                .chain(&own.attribute_by_name)
                .map(|(name, &id)| (name.clone(), id))
                .collect(),
            relationships: parent
                .relationships
                .iter()
                .chain(&own.relationships)
                .copied()
                .collect(),
            relationship_by_name: parent
                .relationship_by_name
                .iter()
                .chain(&own.relationship_by_name)
                .map(|(name, &id)| (name.clone(), id))
                .collect(),
            value_objects: parent
                .value_objects
                .iter()
                .chain(&own.value_objects)
                .copied()
                .collect(),
            value_object_by_name: parent
                .value_object_by_name
                .iter()
                .chain(&own.value_object_by_name)
                .map(|(name, &id)| (name.clone(), id))
                .collect(),
            primary_key: parent.primary_key,
            version: parent.version,
            persistence: parent.persistence,
            temporality: parent.temporality,
            root: parent.root,
        }
    }

    fn apply(self, data: &mut EntityData) {
        data.attributes = self.attributes;
        data.attribute_by_name = self.attribute_by_name;
        data.relationships = self.relationships;
        data.relationship_by_name = self.relationship_by_name;
        data.value_objects = self.value_objects;
        data.value_object_by_name = self.value_object_by_name;
        data.primary_key = self.primary_key;
        data.version = self.version;
        data.persistence = self.persistence;
        data.temporality = self.temporality;
        data.root = self.root;
    }
}

#[cfg(test)]
mod tests;
