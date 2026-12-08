//! Inheritance Mapping's family analysis and Rule Set. Membership, what an
//! entity has through its parents, is resolution's; this module gives each
//! family its meaning: its root, its strategy, its members and their tree.

use std::collections::HashMap;
use std::collections::hash_map::Entry;

use crate::model::{
    AttributeMetadata, Candidate, CandidateDomainModel, EntityMetadata, InheritanceMetadata,
    InheritanceStrategy, Issue, IssueCode, MisplacedFamilyFact, ModelLocation,
};

#[derive(Debug, Clone, Copy)]
pub(crate) enum InheritanceCode {
    Cycle,
    MissingRoot,
    ConcreteWithoutAbstractRoot,
    ConcreteSubtypeWithChildren,
    MissingConcreteSubtype,
    StrategyRedeclared,
    MissingTagValue,
    DuplicateTagValue,
    TagOnConcreteSubtypeStrategy,
    TphRootTableRequired,
    TphDescendantTableForbidden,
    TpcsAbstractTableForbidden,
    TpcsConcreteTableRequired,
    PrimaryKeyMissing,
    PrimaryKeyMultiple,
    TemporalityNotRootOwned,
    OptimisticLockingNotRootOwned,
    PersistenceNotRootOwned,
    MemberShadowing,
    MaterializationKeyCollision,
}

impl IssueCode for InheritanceCode {
    fn code(self) -> &'static str {
        match self {
            Self::Cycle => "inheritance-cycle",
            Self::MissingRoot => "inheritance-missing-root",
            Self::ConcreteWithoutAbstractRoot => "inheritance-concrete-without-abstract-root",
            Self::ConcreteSubtypeWithChildren => "inheritance-concrete-subtype-with-children",
            Self::MissingConcreteSubtype => "inheritance-missing-concrete-subtype",
            Self::StrategyRedeclared => "inheritance-strategy-redeclared",
            Self::MissingTagValue => "inheritance-missing-tag-value",
            Self::DuplicateTagValue => "inheritance-duplicate-tag-value",
            Self::TagOnConcreteSubtypeStrategy => "inheritance-tag-on-concrete-subtype-strategy",
            Self::TphRootTableRequired => "inheritance-tph-root-table-required",
            Self::TphDescendantTableForbidden => "inheritance-tph-descendant-table-forbidden",
            Self::TpcsAbstractTableForbidden => "inheritance-tpcs-abstract-table-forbidden",
            Self::TpcsConcreteTableRequired => "inheritance-tpcs-concrete-table-required",
            Self::PrimaryKeyMissing => "inheritance-primary-key-missing",
            Self::PrimaryKeyMultiple => "inheritance-primary-key-multiple",
            Self::TemporalityNotRootOwned => "inheritance-temporality-not-root-owned",
            Self::OptimisticLockingNotRootOwned => "inheritance-optimistic-locking-not-root-owned",
            Self::PersistenceNotRootOwned => "inheritance-persistence-not-root-owned",
            Self::MemberShadowing => "inheritance-member-shadowing",
            Self::MaterializationKeyCollision => "inheritance-materialization-key-collision",
        }
    }
}

type InheritanceIssue = Issue<InheritanceCode>;
type Entity<'m> = EntityMetadata<'m, Candidate>;

/// The key under which every Wire node of a family participant carries its
/// concrete entity, which no stored member or tag may spell.
const WIRE_TYPE_KEY: &str = "_type";

/// Every inheritance participant of a candidate and the families its rooted
/// participants form. Total over an invalid model: a participant whose
/// ancestry meets a cycle or reaches no root belongs to no family.
pub(crate) struct Families<'m> {
    participants: Vec<Participant<'m>>,
    families: Vec<Family<'m>>,
}

struct Participant<'m> {
    member: Member<'m>,
    ancestry: Ancestry<'m>,
    /// The participants that name it as their parent, in canonical order.
    children: Vec<Entity<'m>>,
}

/// A participant and its role.
#[derive(Clone, Copy)]
struct Member<'m> {
    entity: Entity<'m>,
    inheritance: InheritanceMetadata<'m, Candidate>,
}

enum Ancestry<'m> {
    /// Root first, ending at the participant, and the root's strategy.
    Rooted(Vec<Entity<'m>>, &'m InheritanceStrategy),
    /// The parent links that close on themselves.
    Cyclic(Vec<Entity<'m>>),
    /// The walk left the participants before it reached a root.
    Unrooted,
}

/// One rooted family: its root's strategy and its members in canonical
/// order, the root among them.
struct Family<'m> {
    root: Entity<'m>,
    strategy: &'m InheritanceStrategy,
    members: Vec<Member<'m>>,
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
    let children_of = |entity: Entity<'_>| -> Vec<Entity<'_>> {
        members
            .iter()
            .filter(|member| {
                member
                    .inheritance
                    .parent()
                    .is_some_and(|parent| parent.identity() == entity.identity())
            })
            .map(|member| member.entity)
            .collect()
    };
    let participants: Vec<Participant<'_>> = members
        .iter()
        .map(|&member| Participant {
            member,
            ancestry: ancestry(member.entity),
            children: children_of(member.entity),
        })
        .collect();
    let mut families = participants
        .iter()
        .filter_map(|participant| match &participant.ancestry {
            Ancestry::Rooted(chain, strategy) => Some((chain[0], *strategy, participant.member)),
            Ancestry::Cyclic(_) | Ancestry::Unrooted => None,
        })
        .fold(
            Vec::<Family<'_>>::new(),
            |mut families, (root, strategy, member)| {
                match families
                    .iter_mut()
                    .find(|family| family.root.identity() == root.identity())
                {
                    Some(family) => family.members.push(member),
                    None => families.push(Family {
                        root,
                        strategy,
                        members: vec![member],
                    }),
                }
                families
            },
        );
    families.sort_by(|left, right| left.root.identity().cmp(right.root.identity()));
    Families {
        participants,
        families,
    }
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
    fn is_concrete(&self) -> bool {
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
            .then(|| materialization_issues(&[entity]));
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
    let root = chain[0];
    let descendant =
        (root.identity() != entity.identity()).then(|| root_owned_issues(entity, root));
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
    let rendered = member.is_concrete().then(|| materialization_issues(chain));
    descendant
        .into_iter()
        .flatten()
        .chain(primary_key_issue(entity, chain))
        .chain(shadowing_issues(chain))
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
    temporality
        .into_iter()
        .chain(versions)
        .chain(persistence)
        .collect()
}

/// The one-key rule over the position's ancestry chain, which is what a read
/// or write of the position sees.
fn primary_key_issue(entity: Entity<'_>, chain: &[Entity<'_>]) -> Option<InheritanceIssue> {
    let keys: Vec<AttributeMetadata<'_>> = chain
        .iter()
        .flat_map(EntityMetadata::declared_attributes)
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

/// The position's own members that an ancestor already declares, each
/// related to the nearest declaration it hides.
fn shadowing_issues(chain: &[Entity<'_>]) -> Vec<InheritanceIssue> {
    let (own, ancestors) = (chain[chain.len() - 1], &chain[..chain.len() - 1]);
    let inherited: HashMap<&str, ModelLocation> =
        ancestors
            .iter()
            .rev()
            .fold(HashMap::new(), |mut inherited, ancestor| {
                ancestor.declared_attributes().for_each(|attribute| {
                    inherited
                        .entry(attribute.name())
                        .or_insert_with(|| attribute.location());
                });
                inherited
            });
    own.declared_attributes()
        .filter_map(|attribute| {
            inherited.get(attribute.name()).map(|shadowed| {
                issue(
                    InheritanceCode::MemberShadowing,
                    attribute.location(),
                    vec![shadowed.clone()],
                    "an ancestor already declares this member",
                )
            })
        })
        .collect()
}

/// The key collisions of one rendered node, whose scalar fields render under
/// their columns, over the declarations it is made of, root first.
fn materialization_issues(chain: &[Entity<'_>]) -> Vec<InheritanceIssue> {
    let mut claimed: HashMap<&str, ModelLocation> = HashMap::new();
    chain
        .iter()
        .flat_map(EntityMetadata::declared_attributes)
        .filter_map(|attribute| match claimed.entry(attribute.column()) {
            Entry::Vacant(vacant) => {
                vacant.insert(attribute.location());
                None
            }
            Entry::Occupied(occupied) => Some(issue(
                InheritanceCode::MaterializationKeyCollision,
                attribute.location(),
                vec![occupied.get().clone()],
                "another field of this node already renders under this key",
            )),
        })
        .collect()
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

#[cfg(test)]
mod tests;
