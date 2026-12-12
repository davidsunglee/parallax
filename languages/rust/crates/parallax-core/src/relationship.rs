//! Relationship: the join endpoints of the defining relationships, the Rule
//! Set that judges every relationship's join, pairing and ordering, and the
//! facet an accepted model compiles: each relationship's navigation from the
//! entity declaring it and each entity's referential rank.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap, HashMap, HashSet};

use crate::model::{
    AttributeId, AttributeMetadata, Candidate, CandidateDomainModel, Cardinality, EntityId,
    EntityIdentity, EntityMetadata, Issue, JoinMetadata, MemberPosition, ModelLocation,
    Multiplicity, RelationshipId, RelationshipKind, RelationshipMetadata, issue_codes,
};

issue_codes! {
    pub(crate) enum RelationshipCode {
        JoinSourceInvalid => "relationship-join-source-invalid",
        JoinTypeMismatch => "relationship-join-type-mismatch",
        CardinalityJoinMismatch => "relationship-cardinality-join-mismatch",
        ReverseCycle => "relationship-reverse-cycle",
        ReverseNotDefining => "relationship-reverse-not-defining",
        ReverseInconsistent => "relationship-reverse-inconsistent",
        DefiningDuplicate => "relationship-defining-duplicate",
        OrderOnToOne => "relationship-order-on-to-one",
        OrderAttributeInvalid => "relationship-order-attribute-invalid",
    }
}

type RelationshipIssue = Issue<RelationshipCode>;
type Relationship<'m> = RelationshipMetadata<'m, Candidate>;

/// The join of every defining relationship of a candidate, and the
/// attributes the locally resolvable joins name at either end. Reading it
/// judges nothing: a join whose source its entity lacks names no endpoint.
pub(crate) struct Endpoints<'m> {
    joins: Vec<Join<'m>>,
    joined: HashSet<AttributeId>,
}

struct Join<'m> {
    relationship: Relationship<'m>,
    cardinality: Cardinality,
    ends: JoinMetadata<'m, Candidate>,
}

pub(crate) fn endpoints(candidate: &CandidateDomainModel) -> Endpoints<'_> {
    let joins: Vec<Join<'_>> = candidate
        .entities()
        .flat_map(|entity| entity.declared_relationships())
        .filter_map(|relationship| match relationship.kind() {
            RelationshipKind::Defining {
                cardinality, join, ..
            } => Some(Join {
                relationship,
                cardinality,
                ends: join,
            }),
            RelationshipKind::Reverse { .. } => None,
        })
        .collect();
    let joined = joins
        .iter()
        .filter_map(|Join { ends, .. }| {
            ends.source()
                .map(|source| [source.id(), ends.target().id()])
        })
        .flatten()
        .collect();
    Endpoints { joins, joined }
}

impl Endpoints<'_> {
    /// Whether the attribute is an end of a locally resolvable join.
    pub(crate) fn joins(&self, attribute: &AttributeMetadata<'_>) -> bool {
        self.joined.contains(&attribute.id())
    }
}

/// Every relationship defect of the candidate.
pub(crate) fn validate(
    candidate: &CandidateDomainModel,
    endpoints: &Endpoints<'_>,
) -> Vec<RelationshipIssue> {
    let joins = endpoints.joins.iter().flat_map(join_issues);
    let relationships: Vec<Relationship<'_>> = candidate
        .entities()
        .flat_map(|entity| entity.declared_relationships())
        .collect();
    let closing = closing_chains(&relationships);
    let directions = relationships
        .iter()
        .flat_map(|&relationship| direction_issues(relationship, &closing));
    joins
        .chain(directions)
        .chain(duplicate_claims(candidate))
        .collect()
}

fn issue(
    code: RelationshipCode,
    relationship: Relationship<'_>,
    related: Vec<ModelLocation>,
    message: String,
) -> RelationshipIssue {
    Issue::new(code, relationship.location(), related, message)
}

/// The defects of one defining join: a source its entity lacks, then, when
/// both ends resolve, unequal types and a cardinality the join cannot honour.
fn join_issues(
    &Join {
        relationship,
        cardinality,
        ends: ref join,
    }: &Join<'_>,
) -> Vec<RelationshipIssue> {
    let ends = || vec![join.source_location(), join.target_location()];
    let Some(source) = join.source() else {
        return vec![issue(
            RelationshipCode::JoinSourceInvalid,
            relationship,
            vec![join.source_location()],
            format!(
                "the join source {} names no attribute of {}",
                join.source_name(),
                relationship.entity().identity()
            ),
        )];
    };
    let target = join.target();
    let mismatch = (source.neutral_type() != target.neutral_type()
        || source.multiplicity() != target.multiplicity())
    .then(|| {
        issue(
            RelationshipCode::JoinTypeMismatch,
            relationship,
            ends(),
            format!(
                "{} ({:?}, {:?}) and {} ({:?}, {:?}) have unequal declared types or multiplicities",
                join.source_location(),
                source.neutral_type(),
                source.multiplicity(),
                join.target_location(),
                target.neutral_type(),
                target.multiplicity(),
            ),
        )
    });
    let unidentified = (!identifies_a_one_side(cardinality, source, target)).then(|| {
        issue(
            RelationshipCode::CardinalityJoinMismatch,
            relationship,
            ends(),
            "no side declared one is joined on its entity's primary key".to_owned(),
        )
    });
    mismatch.into_iter().chain(unidentified).collect()
}

/// Whether a side the cardinality calls one is joined on its primary key,
/// the model fact that identifies a single row.
fn identifies_a_one_side(
    cardinality: Cardinality,
    source: AttributeMetadata<'_>,
    target: AttributeMetadata<'_>,
) -> bool {
    (cardinality.source() == Multiplicity::One && source.is_primary_key())
        || (cardinality.target() == Multiplicity::One && target.is_primary_key())
}

/// The defects of one direction: a reverse that reaches no defining
/// relationship or reverses another entity's, and an ordering it cannot
/// have.
fn direction_issues(
    relationship: Relationship<'_>,
    closing: &HashSet<RelationshipId>,
) -> Vec<RelationshipIssue> {
    let (to_one, pairing) = match relationship.kind() {
        RelationshipKind::Defining { cardinality, .. } => {
            (cardinality.target() == Multiplicity::One, None)
        }
        RelationshipKind::Reverse { reverse_of } => match reverse_of.kind() {
            RelationshipKind::Defining {
                cardinality, join, ..
            } => {
                let inconsistent = (!join.target_entity().is(&relationship.entity())).then(|| {
                    issue(
                        RelationshipCode::ReverseInconsistent,
                        relationship,
                        vec![reverse_of.location()],
                        format!(
                            "the defining relationship reaches {}, not {}",
                            join.target_entity().identity(),
                            relationship.entity().identity()
                        ),
                    )
                });
                // Reversing exchanges the sides, so this direction reaches
                // what the defining one starts from.
                (cardinality.source() == Multiplicity::One, inconsistent)
            }
            RelationshipKind::Reverse { .. } => {
                let closes = closing.contains(&relationship.id());
                return vec![unpaired_issue(relationship, reverse_of, closes)];
            }
        },
    };
    let ordered = (to_one && relationship.order_by().next().is_some()).then(|| {
        issue(
            RelationshipCode::OrderOnToOne,
            relationship,
            Vec::new(),
            "a direction that reaches one entity declares an ordering".to_owned(),
        )
    });
    pairing
        .into_iter()
        .chain(order_attribute_issues(relationship))
        .chain(ordered)
        .collect()
}

/// The relationships whose chain of peers closes on itself rather than
/// reaching a defining relationship. Each link is walked once: a chain that
/// meets a classified relationship shares its outcome.
fn closing_chains(relationships: &[Relationship<'_>]) -> HashSet<RelationshipId> {
    let mut outcomes: HashMap<RelationshipId, bool> = HashMap::new();
    for &start in relationships {
        let mut path = HashSet::new();
        let mut current = start;
        let closes = loop {
            if let Some(&known) = outcomes.get(&current.id()) {
                break known;
            }
            if !path.insert(current.id()) {
                break true;
            }
            match current.kind() {
                RelationshipKind::Reverse { reverse_of } => current = reverse_of,
                RelationshipKind::Defining { .. } => break false,
            }
        };
        outcomes.extend(path.into_iter().map(|id| (id, closes)));
    }
    outcomes
        .into_iter()
        .filter_map(|(id, closes)| closes.then_some(id))
        .collect()
}

/// A reverse whose peer is another reverse: the chain closes on itself, or
/// it reaches a relationship that owns no join to derive from.
fn unpaired_issue(
    relationship: Relationship<'_>,
    peer: Relationship<'_>,
    cycle: bool,
) -> RelationshipIssue {
    let (code, message) = if cycle {
        (
            RelationshipCode::ReverseCycle,
            "the chain of reverse relationships reaches no defining relationship",
        )
    } else {
        (
            RelationshipCode::ReverseNotDefining,
            "the named relationship owns no join to derive this direction from",
        )
    };
    issue(
        code,
        relationship,
        vec![peer.location()],
        message.to_owned(),
    )
}

/// The ordering terms over a scalar collection, which has no
/// whole-collection order, each attribute once.
fn order_attribute_issues(relationship: Relationship<'_>) -> Vec<RelationshipIssue> {
    let target = relationship.target();
    let mut reported = HashSet::new();
    relationship
        .order_by()
        .map(|term| term.attribute())
        .filter(|attribute| attribute.multiplicity() == Multiplicity::Many)
        .filter(|attribute| reported.insert(attribute.id()))
        .map(|attribute| {
            issue(
                RelationshipCode::OrderAttributeInvalid,
                relationship,
                vec![ModelLocation::Attribute(
                    target.identity().clone(),
                    attribute.name().to_owned().into(),
                )],
                format!(
                    "the ordering term {} names a scalar collection, which has no whole-collection order",
                    attribute.name()
                ),
            )
        })
        .collect()
}

/// The reverses beyond the first that claim one defining relationship,
/// each related to the first in canonical order. A reverse whose peer is
/// another reverse claims nothing.
fn duplicate_claims(candidate: &CandidateDomainModel) -> Vec<RelationshipIssue> {
    let claims: BTreeMap<(&EntityIdentity, &str), Vec<Relationship<'_>>> = candidate
        .entities()
        .flat_map(|entity| entity.declared_relationships())
        .filter_map(|relationship| match relationship.kind() {
            RelationshipKind::Reverse { reverse_of } => match reverse_of.kind() {
                RelationshipKind::Defining { .. } => Some((reverse_of, relationship)),
                RelationshipKind::Reverse { .. } => None,
            },
            RelationshipKind::Defining { .. } => None,
        })
        .fold(BTreeMap::new(), |mut claims, (claimed, claimant)| {
            claims
                .entry((claimed.entity().identity(), claimed.name()))
                .or_insert_with(Vec::new)
                .push(claimant);
            claims
        });
    claims
        .into_values()
        .flat_map(|mut claimants| {
            claimants.sort_by_key(|claimant| (claimant.entity().identity(), claimant.name()));
            let first = claimants[0];
            claimants
                .into_iter()
                .skip(1)
                .map(move |extra| {
                    issue(
                        RelationshipCode::DefiningDuplicate,
                        extra,
                        vec![first.location()],
                        "another reverse relationship already claims this association".to_owned(),
                    )
                })
                .collect::<Vec<_>>()
        })
        .collect()
}

/// Every relationship's navigation from the entity declaring it, by that
/// entity and its place there, and every entity's referential rank, by
/// entity.
#[derive(Debug)]
pub(crate) struct RelationshipFacet {
    navigations: Vec<Box<[RelationshipNavigation]>>,
    ranks: Box<[u32]>,
}

/// The facet of an accepted candidate.
pub(crate) fn compile(candidate: &CandidateDomainModel) -> RelationshipFacet {
    let navigations = candidate
        .entities()
        .map(|entity| entity.declared_relationships().map(navigation).collect())
        .collect();
    let mut dependents = vec![Vec::new(); candidate.entities().len()];
    for (holder, held) in candidate
        .entities()
        .flat_map(|entity| entity.declared_relationships())
        .filter_map(foreign_key)
    {
        dependents[held.index()].push(holder.index());
    }
    RelationshipFacet {
        navigations,
        ranks: referential_ranks(&dependents),
    }
}

/// The navigation of an accepted declaration from the entity declaring it.
/// A reverse declaration takes its defining peer's join with the sides
/// swapped and the cardinality inverted.
fn navigation(relationship: Relationship<'_>) -> RelationshipNavigation {
    let (defined_by, to_many, source, target_member) = match defining(relationship) {
        Ok((cardinality, join)) => (
            relationship.id(),
            cardinality.target() == Multiplicity::Many,
            joined_source(join),
            join.target(),
        ),
        Err(peer) => {
            let (cardinality, join) = defining(peer).ok().unwrap_or_else(|| unreachable!());
            (
                peer.id(),
                cardinality.source() == Multiplicity::Many,
                join.target(),
                joined_source(join),
            )
        }
    };
    let position = |entity: EntityMetadata<'_, Candidate>, attribute: AttributeMetadata<'_>| {
        let member = entity.member_named(attribute.name());
        member.unwrap_or_else(|| unreachable!())
    };
    let (entity, target) = (relationship.entity(), relationship.target());
    RelationshipNavigation {
        relationship: relationship.id(),
        defined_by,
        source_member: position(entity, source),
        target_entity: target.id(),
        target_member: position(target, target_member),
        to_many,
    }
}

/// A defining relationship's cardinality and join, or the defining
/// relationship a reverse one names.
fn defining(
    relationship: Relationship<'_>,
) -> Result<(Cardinality, JoinMetadata<'_, Candidate>), Relationship<'_>> {
    match relationship.kind() {
        RelationshipKind::Defining {
            cardinality, join, ..
        } => Ok((cardinality, join)),
        RelationshipKind::Reverse { reverse_of } => Err(reverse_of),
    }
}

/// The source of a join formation accepted, which its entity has.
fn joined_source(join: JoinMetadata<'_, Candidate>) -> AttributeMetadata<'_> {
    join.source().unwrap_or_else(|| unreachable!())
}

/// The entity holding the foreign key a defining relationship's join
/// implies, and the entity it references: the side joined on a member other
/// than its primary key references the side joined on its primary key. A
/// join of two primary keys, or of neither, implies none.
fn foreign_key(relationship: Relationship<'_>) -> Option<(EntityId, EntityId)> {
    let (_, join) = defining(relationship).ok()?;
    let (source, target) = (relationship.entity().id(), join.target_entity().id());
    match (
        joined_source(join).is_primary_key(),
        join.target().is_primary_key(),
    ) {
        (true, false) => Some((target, source)),
        (false, true) => Some((source, target)),
        (true, true) | (false, false) => None,
    }
}

/// Each entity's referential rank, from the entities holding a foreign key
/// to it, once per key: among the entities whose referenced entities are
/// all ranked, the earliest in canonical order ranks next. An entity on a
/// cycle of references, a reference to itself included, never becomes
/// ready, so once none is, each still unranked follows in canonical order.
fn referential_ranks(dependents: &[Vec<usize>]) -> Box<[u32]> {
    let mut waiting = vec![0_usize; dependents.len()];
    for &dependent in dependents.iter().flatten() {
        waiting[dependent] += 1;
    }
    let mut ready: BinaryHeap<Reverse<usize>> = (0..dependents.len())
        .filter(|&entity| waiting[entity] == 0)
        .map(Reverse)
        .collect();
    let mut order = Vec::with_capacity(dependents.len());
    while let Some(Reverse(entity)) = ready.pop() {
        order.push(entity);
        for &dependent in &dependents[entity] {
            waiting[dependent] -= 1;
            if waiting[dependent] == 0 {
                ready.push(Reverse(dependent));
            }
        }
    }
    let ranked: HashSet<usize> = order.iter().copied().collect();
    order.extend((0..dependents.len()).filter(|entity| !ranked.contains(entity)));
    let mut ranks = vec![0_u32; dependents.len()].into_boxed_slice();
    for (rank, entity) in order.into_iter().enumerate() {
        ranks[entity] = u32::try_from(rank).unwrap_or(u32::MAX);
    }
    ranks
}

impl RelationshipMetadata<'_> {
    /// The relationship taken from any entity that has it.
    pub(crate) fn navigation(&self) -> RelationshipNavigation {
        let RelationshipId { entity, position } = self.id();
        self.facets().relationship.navigations[entity.index()][position]
    }
}

impl EntityMetadata<'_> {
    /// The entity's referential rank: every entity it holds a foreign key
    /// to ranks lower, so ascending rank is an order inserts can take and
    /// descending rank one deletions can.
    pub(crate) fn referential_rank(&self) -> u32 {
        self.facets().relationship.ranks[self.id().index()]
    }
}

/// One relationship of an accepted model taken from one of its ends, as the
/// facet answers it: the declaration navigated, the defining declaration it
/// is or reverses, the members its join correlates, and whether it reaches
/// many entities. A reverse declaration has its defining join's sides
/// swapped and its cardinality inverted, so either end is navigated alike.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct RelationshipNavigation {
    relationship: RelationshipId,
    defined_by: RelationshipId,
    source_member: MemberPosition,
    target_entity: EntityId,
    target_member: MemberPosition,
    to_many: bool,
}

impl RelationshipNavigation {
    /// The member of the entity the navigation starts from that the join
    /// correlates.
    pub(crate) fn source_member(self) -> MemberPosition {
        self.source_member
    }

    /// The entity the navigation is taken from, which numbers its source
    /// member.
    pub(crate) fn source_entity(self) -> EntityId {
        self.relationship.entity
    }

    /// The entity the navigation reaches.
    pub(crate) fn target_entity(self) -> EntityId {
        self.target_entity
    }

    /// The member of the target the join correlates.
    pub(crate) fn target_member(self) -> MemberPosition {
        self.target_member
    }

    pub(crate) fn to_many(self) -> bool {
        self.to_many
    }

    /// Whether the navigation, taken from the entity `arrival` reached,
    /// leads back to the object `arrival` started from: it reaches one
    /// entity, and it and `arrival` navigate one defining declaration from
    /// its two ends, so the arrived-at row's join member holds the
    /// arrival's own source value.
    pub(crate) fn returns_along(self, arrival: Self) -> bool {
        !self.to_many
            && self.defined_by == arrival.defined_by
            && self.relationship != arrival.relationship
    }
}
