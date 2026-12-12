//! The family analysis and the Inheritance Rule Set. Membership, what an
//! entity has through its parents, is resolution's; this module gives each
//! family its meaning: its root, its strategy, its members and their tree.

use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, HashMap, HashSet};

use super::WIRE_TYPE_KEY;
use crate::model::{
    AttributeMetadata, Candidate, CandidateDomainModel, EntityIdentity, EntityMetadata,
    InheritanceMetadata, InheritanceStrategy, Issue, MisplacedFamilyFact, ModelLocation,
    RelationshipMetadata, issue_codes,
};

issue_codes! {
    pub(crate) enum InheritanceCode {
        Cycle => "inheritance-cycle",
        MissingRoot => "inheritance-missing-root",
        ConcreteWithoutAbstractRoot => "inheritance-concrete-without-abstract-root",
        ConcreteSubtypeWithChildren => "inheritance-concrete-subtype-with-children",
        MissingConcreteSubtype => "inheritance-missing-concrete-subtype",
        StrategyRedeclared => "inheritance-strategy-redeclared",
        MissingTagValue => "inheritance-missing-tag-value",
        DuplicateTagValue => "inheritance-duplicate-tag-value",
        TagOnConcreteSubtypeStrategy => "inheritance-tag-on-concrete-subtype-strategy",
        TphRootTableRequired => "inheritance-tph-root-table-required",
        TphDescendantTableForbidden => "inheritance-tph-descendant-table-forbidden",
        TpcsAbstractTableForbidden => "inheritance-tpcs-abstract-table-forbidden",
        TpcsConcreteTableRequired => "inheritance-tpcs-concrete-table-required",
        PrimaryKeyMissing => "inheritance-primary-key-missing",
        PrimaryKeyMultiple => "inheritance-primary-key-multiple",
        TemporalityNotRootOwned => "inheritance-temporality-not-root-owned",
        OptimisticLockingNotRootOwned => "inheritance-optimistic-locking-not-root-owned",
        PersistenceNotRootOwned => "inheritance-persistence-not-root-owned",
        LayoutNotRootOwned => "inheritance-layout-not-root-owned",
        MemberShadowing => "inheritance-member-shadowing",
        MaterializationKeyCollision => "inheritance-materialization-key-collision",
    }
}

type InheritanceIssue = Issue<InheritanceCode>;
type Entity<'m> = EntityMetadata<'m, Candidate>;

/// Every inheritance participant of a candidate and the families its rooted
/// participants form. Total over an invalid model: a participant whose
/// ancestry meets a cycle or reaches no root belongs to no family.
pub(crate) struct Families<'m> {
    participants: Vec<Participant<'m>>,
    pub(super) families: Vec<Family<'m>>,
}

pub(super) struct Participant<'m> {
    pub(super) member: Member<'m>,
    pub(super) ancestry: Ancestry<'m>,
    /// The participants that name it as their parent, in canonical order.
    children: Vec<Entity<'m>>,
}

/// A participant and its role.
#[derive(Clone, Copy)]
pub(super) struct Member<'m> {
    pub(super) entity: Entity<'m>,
    pub(super) inheritance: InheritanceMetadata<'m, Candidate>,
}

pub(super) enum Ancestry<'m> {
    /// Root first, ending at the participant, and the root's strategy.
    Rooted(Vec<Entity<'m>>, &'m InheritanceStrategy),
    /// The parent links that close on themselves.
    Cyclic(Vec<Entity<'m>>),
    /// The walk left the participants before it reached a root.
    Unrooted,
}

/// One rooted family: its root's strategy and its members in canonical
/// order, the root among them.
pub(super) struct Family<'m> {
    pub(super) root: Entity<'m>,
    pub(super) strategy: &'m InheritanceStrategy,
    pub(super) members: Vec<Member<'m>>,
}

/// One independent physical mapping owner and the table it lays out: a
/// standalone entity, a table-per-hierarchy family, or a concrete subtype of
/// a table-per-concrete-subtype family.
pub(crate) struct TableGroup<'m> {
    /// The entity whose declaration supplies the table.
    pub(crate) owner: Entity<'m>,
    /// The entity whose declaration carries the root-owned policies: the
    /// owner, but for a table-per-concrete-subtype subtype, its root.
    pub(crate) root: Entity<'m>,
    pub(crate) table: &'m str,
    /// The tag column of a table-per-hierarchy family.
    pub(crate) tag_column: Option<&'m str>,
    /// The declarations whose members the table holds, in the family
    /// declaration sequence.
    pub(crate) declarations: Vec<Entity<'m>>,
}

pub(crate) fn families(candidate: &CandidateDomainModel) -> Families<'_> {
    let members: Vec<Member<'_>> = candidate
        .entities()
        .filter_map(|entity| {
            entity.inheritance().map(|inheritance| Member {
                entity,
                inheritance,
            })
        })
        .collect();
    let mut children: HashMap<&EntityIdentity, Vec<Entity<'_>>> = members
        .iter()
        .filter_map(|member| {
            member
                .inheritance
                .parent()
                .map(|parent| (parent.identity(), member.entity))
        })
        .fold(HashMap::new(), |mut children, (parent, child)| {
            children.entry(parent).or_default().push(child);
            children
        });
    let participants: Vec<Participant<'_>> = members
        .iter()
        .map(|&member| Participant {
            member,
            ancestry: ancestry(member.entity),
            children: children
                .remove(member.entity.identity())
                .unwrap_or_default(),
        })
        .collect();
    let families = participants
        .iter()
        .filter_map(|participant| match &participant.ancestry {
            Ancestry::Rooted(chain, strategy) => Some((chain[0], *strategy, participant.member)),
            Ancestry::Cyclic(_) | Ancestry::Unrooted => None,
        })
        .fold(
            BTreeMap::<&EntityIdentity, Family<'_>>::new(),
            |mut families, (root, strategy, member)| {
                families
                    .entry(root.identity())
                    .or_insert_with(|| Family {
                        root,
                        strategy,
                        members: Vec::new(),
                    })
                    .members
                    .push(member);
                families
            },
        )
        .into_values()
        .collect();
    Families {
        participants,
        families,
    }
}

impl<'m> Families<'m> {
    /// Every mapping owner whose family, strategy, ancestry and table are
    /// unambiguous, in canonical owner order. A malformed family or a
    /// missing table is the Inheritance Rule Set's to report, so it forms no
    /// group.
    pub(crate) fn table_groups(&self, candidate: &'m CandidateDomainModel) -> Vec<TableGroup<'m>> {
        let chains = self.chains();
        let standalone = candidate
            .entities()
            .filter(|entity| entity.inheritance().is_none())
            .filter_map(|entity| {
                entity.table().map(|table| TableGroup {
                    owner: entity,
                    root: entity,
                    table,
                    tag_column: None,
                    declarations: vec![entity],
                })
            });
        let families = self
            .families
            .iter()
            .flat_map(|family| family_groups(family, &chains));
        let mut groups: Vec<TableGroup<'m>> = standalone.chain(families).collect();
        groups.sort_by(|left, right| left.owner.identity().cmp(right.owner.identity()));
        groups
    }

    /// `family`'s declaration sequence over the root-first chains of its
    /// concrete subtypes.
    pub(super) fn declarations(&self, family: &Family<'m>) -> Vec<Entity<'m>> {
        declaration_sequence(family, &self.chains())
    }

    /// Each rooted participant's ancestry, root first and ending at it.
    fn chains(&self) -> HashMap<&EntityIdentity, &[Entity<'m>]> {
        self.participants
            .iter()
            .filter_map(|participant| match &participant.ancestry {
                Ancestry::Rooted(chain, _) => {
                    Some((participant.member.entity.identity(), chain.as_slice()))
                }
                Ancestry::Cyclic(_) | Ancestry::Unrooted => None,
            })
            .collect()
    }
}

fn family_groups<'m>(
    family: &Family<'m>,
    chains: &HashMap<&EntityIdentity, &[Entity<'m>]>,
) -> Vec<TableGroup<'m>> {
    let concretes = family.members.iter().filter(|member| member.is_concrete());
    match family.strategy {
        InheritanceStrategy::TablePerHierarchy { tag_column } => family
            .root
            .table()
            .map(|table| TableGroup {
                owner: family.root,
                root: family.root,
                table,
                tag_column: Some(tag_column),
                declarations: declaration_sequence(family, chains),
            })
            .into_iter()
            .collect(),
        InheritanceStrategy::TablePerConcreteSubtype => concretes
            .filter_map(|member| {
                let chain = chains.get(member.entity.identity())?;
                member.entity.table().map(|table| TableGroup {
                    owner: member.entity,
                    root: family.root,
                    table,
                    tag_column: None,
                    declarations: chain.to_vec(),
                })
            })
            .collect(),
    }
}

/// The family declaration sequence over its concretes' root-first chains,
/// in canonical order, among `chains`: each ancestor at its first
/// encounter, then the concretes, then every dormant member, the root first
/// and the rest in canonical order.
fn declaration_sequence<'m>(
    family: &Family<'m>,
    chains: &HashMap<&EntityIdentity, &[Entity<'m>]>,
) -> Vec<Entity<'m>> {
    let chains: Vec<&[Entity<'m>]> = family
        .members
        .iter()
        .filter(|member| member.is_concrete())
        .filter_map(|member| chains.get(member.entity.identity()).copied())
        .collect();
    let mut encountered: HashSet<&EntityIdentity> = chains
        .iter()
        .filter_map(|chain| chain.last().map(EntityMetadata::identity))
        .collect();
    let ancestors: Vec<Entity<'m>> = chains
        .iter()
        .flat_map(|chain| chain.split_last().map_or(&[][..], |(_, above)| above))
        .filter(|ancestor| encountered.insert(ancestor.identity()))
        .copied()
        .collect();
    let concretes = chains.iter().filter_map(|chain| chain.last().copied());
    let dormant = std::iter::once(family.root)
        .chain(family.members.iter().map(|member| member.entity))
        .filter(|member| encountered.insert(member.identity()))
        .collect::<Vec<_>>();
    ancestors
        .into_iter()
        .chain(concretes)
        .chain(dormant)
        .collect()
}

/// The ancestry walk of a participant, upward through its parents.
fn ancestry(entity: Entity<'_>) -> Ancestry<'_> {
    let mut path: Vec<Entity<'_>> = Vec::new();
    let mut position = entity;
    loop {
        if let Some(start) = path
            .iter()
            .position(|seen| seen.identity() == position.identity())
        {
            return Ancestry::Cyclic(path.split_off(start));
        }
        path.push(position);
        match position.inheritance() {
            Some(InheritanceMetadata::Root(strategy)) => {
                path.reverse();
                return Ancestry::Rooted(path, strategy);
            }
            inheritance => match inheritance.and_then(|subtype| subtype.parent()) {
                Some(parent) => position = parent,
                None => return Ancestry::Unrooted,
            },
        }
    }
}

impl Member<'_> {
    pub(super) fn is_concrete(&self) -> bool {
        matches!(
            self.inheritance,
            InheritanceMetadata::ConcreteSubtype { .. }
        )
    }
}

/// Every family or materialization-key defect of the candidate.
pub(crate) fn validate(
    candidate: &CandidateDomainModel,
    families: &Families<'_>,
) -> Vec<InheritanceIssue> {
    let entities = candidate.entities().flat_map(|entity| {
        let standalone = entity
            .inheritance()
            .is_none()
            .then(|| materialization_issues(entity));
        type_column_issues(entity)
            .into_iter()
            .chain(misplaced_issues(entity))
            .chain(standalone.into_iter().flatten())
    });
    let participants =
        families
            .participants
            .iter()
            .flat_map(|participant| match &participant.ancestry {
                Ancestry::Rooted(chain, _) => position_issues(participant, chain),
                Ancestry::Cyclic(entities) => vec![cycle_issue(entities)],
                Ancestry::Unrooted => vec![unrooted_issue(participant)],
            });
    let families = families.families.iter().flat_map(family_issues);
    entities.chain(participants).chain(families).collect()
}

fn issue(
    code: InheritanceCode,
    location: ModelLocation,
    related: Vec<ModelLocation>,
    message: &str,
) -> InheritanceIssue {
    Issue::new(code, location, related, message.to_owned())
}

/// One cycle, stated from its canonically first entity, so every walk that
/// meets it reports the same issue.
fn cycle_issue(entities: &[Entity<'_>]) -> InheritanceIssue {
    let first = (0..entities.len())
        .min_by_key(|&position| entities[position].identity())
        .unwrap_or_default();
    issue(
        InheritanceCode::Cycle,
        entities[first].location(),
        entities[first + 1..]
            .iter()
            .chain(&entities[..first])
            .map(EntityMetadata::location)
            .collect(),
        "inheritance parent links form a cycle",
    )
}

fn unrooted_issue(participant: &Participant<'_>) -> InheritanceIssue {
    let (code, message) = if participant.member.is_concrete() {
        (
            InheritanceCode::ConcreteWithoutAbstractRoot,
            "the ancestry of this concrete subtype reaches no abstract root",
        )
    } else {
        (
            InheritanceCode::MissingRoot,
            "the ancestry of this abstract position reaches no abstract root",
        )
    };
    issue(
        code,
        participant.member.entity.location(),
        Vec::new(),
        message,
    )
}

/// The rules asked of one rooted position over its ancestry chain.
fn position_issues(participant: &Participant<'_>, chain: &[Entity<'_>]) -> Vec<InheritanceIssue> {
    let member = participant.member;
    let entity = member.entity;
    let (root_owned, shadowing) = match chain {
        [root, .., _] => (
            root_owned_issues(entity, *root),
            shadowing_issues(entity, chain),
        ),
        _ => (Vec::new(), Vec::new()),
    };
    let leaf = (member.is_concrete() && !participant.children.is_empty()).then(|| {
        issue(
            InheritanceCode::ConcreteSubtypeWithChildren,
            entity.location(),
            participant
                .children
                .iter()
                .map(EntityMetadata::location)
                .collect(),
            "this concrete subtype is the parent of other positions; only leaves may be concrete",
        )
    });
    let rendered = member.is_concrete().then(|| materialization_issues(entity));
    root_owned
        .into_iter()
        .chain(primary_key_issue(entity))
        .chain(shadowing)
        .chain(leaf)
        .chain(rendered.into_iter().flatten())
        .collect()
}

/// The facts a descendant may not declare because its family root owns them.
fn root_owned_issues(entity: Entity<'_>, root: Entity<'_>) -> Vec<InheritanceIssue> {
    let related = || vec![root.location()];
    let temporality = entity.declared_temporality().map(|_| {
        issue(
            InheritanceCode::TemporalityNotRootOwned,
            entity.location(),
            related(),
            "only a family root declares a temporality",
        )
    });
    let versions = entity
        .declared_attributes()
        .filter(AttributeMetadata::optimistic_locking)
        .map(|attribute| {
            issue(
                InheritanceCode::OptimisticLockingNotRootOwned,
                attribute.location(),
                related(),
                "only a family root declares an optimistic-locking attribute",
            )
        });
    let persistence = entity.declared_persistence().map(|_| {
        issue(
            InheritanceCode::PersistenceNotRootOwned,
            entity.location(),
            related(),
            "only a family root declares a Persistence Mode",
        )
    });
    let layout = entity.declared_storage().map(|_| {
        issue(
            InheritanceCode::LayoutNotRootOwned,
            entity.location(),
            related(),
            "only a family root declares a Storage Layout",
        )
    });
    temporality
        .into_iter()
        .chain(versions)
        .chain(persistence)
        .chain(layout)
        .collect()
}

/// The one-key rule over the attributes the position has through its
/// ancestry chain, which is what a read or write of the position sees.
fn primary_key_issue(entity: Entity<'_>) -> Option<InheritanceIssue> {
    let keys: Vec<AttributeMetadata<'_>> = entity
        .attributes()
        .filter(AttributeMetadata::is_primary_key)
        .collect();
    match keys.len() {
        0 => Some(issue(
            InheritanceCode::PrimaryKeyMissing,
            entity.location(),
            Vec::new(),
            "the ancestry chain declares no primary-key attribute",
        )),
        1 => None,
        _ => Some(issue(
            InheritanceCode::PrimaryKeyMultiple,
            entity.location(),
            keys.iter().map(AttributeMetadata::location).collect(),
            "the ancestry chain declares more than one primary-key attribute",
        )),
    }
}

/// The descendant's own members, attributes, relationships then value
/// objects, that an ancestor already declares, each related to the nearest
/// declaration it hides. Members share one namespace, so a member of one
/// kind can hide one of another.
fn shadowing_issues(entity: Entity<'_>, chain: &[Entity<'_>]) -> Vec<InheritanceIssue> {
    let ancestors = &chain[..chain.len() - 1];
    let own = entity
        .declared_attributes()
        .map(|attribute| (attribute.name(), attribute.location()))
        .chain(
            entity
                .declared_relationships()
                .map(|relationship| (relationship.name(), relationship.location())),
        )
        .chain(
            entity
                .declared_value_objects()
                .map(|value_object| (value_object.name(), value_object.location())),
        );
    own.filter_map(|(name, location)| {
        ancestors.iter().rev().find_map(|ancestor| {
            declared_member(*ancestor, name).map(|shadowed| {
                issue(
                    InheritanceCode::MemberShadowing,
                    location.clone(),
                    vec![shadowed],
                    "an ancestor already declares this member",
                )
            })
        })
    })
    .collect()
}

/// The location of the member the entity's own declaration holds under the
/// name: an attribute, then a relationship, then a value object.
fn declared_member(entity: Entity<'_>, name: &str) -> Option<ModelLocation> {
    let attribute = entity
        .attribute(name)
        .filter(|attribute| attribute.entity() == entity.identity())
        .map(|attribute| attribute.location());
    attribute
        .or_else(|| {
            entity
                .relationship(name)
                .filter(|relationship| relationship.entity().is(&entity))
                .map(|relationship| relationship.location())
        })
        .or_else(|| {
            entity
                .value_object(name)
                .filter(|value_object| value_object.entity() == entity.identity())
                .map(|value_object| value_object.location())
        })
}

/// Each spelling claimed twice among the entity's attribute columns, value
/// object occurrence names and relationship names, root first, and each
/// attribute column that opens a relationship's narrowed-view key. The rule
/// constrains physical columns; graph keys are declared names and need no
/// such guard.
fn materialization_issues(entity: Entity<'_>) -> Vec<InheritanceIssue> {
    let mut claimed: HashMap<&str, ModelLocation> = HashMap::new();
    let keys = entity
        .attributes()
        .map(|attribute| (attribute.column(), attribute.location()))
        .chain(
            entity
                .value_objects()
                .map(|value_object| (value_object.name(), value_object.location())),
        )
        .chain(
            entity
                .relationships()
                .map(|relationship| (relationship.name(), relationship.location())),
        );
    let collisions: Vec<InheritanceIssue> = keys
        .filter_map(|(key, location)| match claimed.entry(key) {
            Entry::Vacant(vacant) => {
                vacant.insert(location);
                None
            }
            Entry::Occupied(occupied) => Some(issue(
                InheritanceCode::MaterializationKeyCollision,
                location,
                vec![occupied.get().clone()],
                "this column or name is already spelled by another member of this entity",
            )),
        })
        .collect();
    let relationships: Vec<RelationshipMetadata<'_, Candidate>> = entity.relationships().collect();
    let narrowed = entity.attributes().flat_map(|attribute| {
        relationships
            .iter()
            .filter(move |relationship| {
                attribute
                    .column()
                    .starts_with(&format!("{}[", relationship.name()))
            })
            .map(move |relationship| {
                issue(
                    InheritanceCode::MaterializationKeyCollision,
                    attribute.location(),
                    vec![relationship.location()],
                    "this column occupies the narrowed-view keys of a relationship",
                )
            })
    });
    collisions.into_iter().chain(narrowed).collect()
}

/// The members and tag the entity stores in a column spelled like the key
/// of a node's concrete entity.
fn type_column_issues(entity: Entity<'_>) -> Vec<InheritanceIssue> {
    let tag =
        match entity.inheritance() {
            Some(InheritanceMetadata::Root(InheritanceStrategy::TablePerHierarchy {
                tag_column,
            })) if tag_column == WIRE_TYPE_KEY => Some(entity.location()),
            _ => None,
        };
    entity
        .declared_attributes()
        .filter(|attribute| attribute.column() == WIRE_TYPE_KEY)
        .map(|attribute| attribute.location())
        .chain(
            entity
                .declared_value_objects()
                .filter(|value_object| value_object.column() == WIRE_TYPE_KEY)
                .map(|value_object| value_object.location()),
        )
        .chain(tag)
        .map(|location| {
            issue(
                InheritanceCode::MaterializationKeyCollision,
                location,
                vec![entity.location()],
                "this column spells the key of a node's concrete entity",
            )
        })
        .collect()
}

fn misplaced_issues(entity: Entity<'_>) -> Vec<InheritanceIssue> {
    entity
        .misplaced_family_facts()
        .iter()
        .map(|fact| match fact {
            MisplacedFamilyFact::SubtypeStrategy => issue(
                InheritanceCode::StrategyRedeclared,
                entity.location(),
                Vec::new(),
                "only a family root declares the strategy",
            ),
            MisplacedFamilyFact::TablePerConcreteSubtypeTag => issue(
                InheritanceCode::TagOnConcreteSubtypeStrategy,
                entity.location(),
                Vec::new(),
                "a table-per-concrete-subtype family has no tag column",
            ),
        })
        .collect()
}

/// The rules asked of one family as composed: its membership, then its
/// strategy's tables and tags.
fn family_issues(family: &Family<'_>) -> Vec<InheritanceIssue> {
    let missing_concrete = (!family.members.iter().any(Member::is_concrete)).then(|| {
        issue(
            InheritanceCode::MissingConcreteSubtype,
            family.root.location(),
            Vec::new(),
            "this family contains no concrete subtype, so no position in it owns rows",
        )
    });
    let strategy = match family.strategy {
        InheritanceStrategy::TablePerHierarchy { .. } => hierarchy_issues(family),
        InheritanceStrategy::TablePerConcreteSubtype => concrete_subtype_issues(family),
    };
    missing_concrete.into_iter().chain(strategy).collect()
}

fn hierarchy_issues(family: &Family<'_>) -> Vec<InheritanceIssue> {
    let root = family.root;
    let tables = family.members.iter().filter_map(|member| {
        let entity = member.entity;
        match (entity.identity() == root.identity(), entity.table()) {
            (true, None) => Some(issue(
                InheritanceCode::TphRootTableRequired,
                entity.location(),
                Vec::new(),
                "this table-per-hierarchy root declares no shared table",
            )),
            (false, Some(_)) => Some(issue(
                InheritanceCode::TphDescendantTableForbidden,
                entity.location(),
                vec![root.location()],
                "this descendant declares a table its family root already owns",
            )),
            _ => None,
        }
    });
    let mut claimed: HashMap<&str, ModelLocation> = HashMap::new();
    let tags = family
        .members
        .iter()
        .filter_map(|member| match member.inheritance {
            InheritanceMetadata::ConcreteSubtype { tag_value, .. } => {
                Some((member.entity, tag_value))
            }
            _ => None,
        })
        .filter_map(|(entity, tag_value)| match tag_value {
            None => Some(issue(
                InheritanceCode::MissingTagValue,
                entity.location(),
                Vec::new(),
                "this table-per-hierarchy concrete subtype declares no tag value",
            )),
            Some(value) => match claimed.entry(value) {
                Entry::Vacant(vacant) => {
                    vacant.insert(entity.location());
                    None
                }
                Entry::Occupied(occupied) => Some(issue(
                    InheritanceCode::DuplicateTagValue,
                    entity.location(),
                    vec![occupied.get().clone()],
                    "another concrete subtype of this family claims this tag value",
                )),
            },
        })
        .collect::<Vec<_>>();
    tables.chain(tags).collect()
}

fn concrete_subtype_issues(family: &Family<'_>) -> Vec<InheritanceIssue> {
    family
        .members
        .iter()
        .flat_map(|member| {
            let entity = member.entity;
            match member.inheritance {
                InheritanceMetadata::ConcreteSubtype { tag_value, .. } => {
                    let table = entity.table().is_none().then(|| {
                        issue(
                            InheritanceCode::TpcsConcreteTableRequired,
                            entity.location(),
                            Vec::new(),
                            "this concrete subtype declares no table and shares none",
                        )
                    });
                    let tag = tag_value.map(|_| {
                        issue(
                            InheritanceCode::TagOnConcreteSubtypeStrategy,
                            entity.location(),
                            vec![family.root.location()],
                            "this family tells its subtypes apart by table, so no tag value applies",
                        )
                    });
                    table.into_iter().chain(tag).collect::<Vec<_>>()
                }
                InheritanceMetadata::Root(_) | InheritanceMetadata::AbstractSubtype { .. } => entity
                    .table()
                    .map(|_| {
                        issue(
                            InheritanceCode::TpcsAbstractTableForbidden,
                            entity.location(),
                            Vec::new(),
                            "this abstract position owns no rows, so it declares no table",
                        )
                    })
                    .into_iter()
                    .collect(),
            }
        })
        .collect()
}
