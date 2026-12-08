//! Relationship formation: the join endpoints of the defining relationships,
//! and the Rule Set that judges every relationship's join, pairing and
//! ordering.

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::model::{
    AttributeId, AttributeMetadata, Candidate, CandidateDomainModel, Cardinality, EntityIdentity,
    Issue, IssueCode, JoinMetadata, ModelLocation, Multiplicity, RelationshipId, RelationshipKind,
    RelationshipMetadata,
};

#[derive(Debug, Clone, Copy)]
pub(crate) enum RelationshipCode {
    JoinSourceInvalid,
    JoinTypeMismatch,
    CardinalityJoinMismatch,
    ReverseCycle,
    ReverseNotDefining,
    ReverseInconsistent,
    DefiningDuplicate,
    OrderOnToOne,
    OrderAttributeInvalid,
}

impl IssueCode for RelationshipCode {
    fn code(self) -> &'static str {
        match self {
            Self::JoinSourceInvalid => "relationship-join-source-invalid",
            Self::JoinTypeMismatch => "relationship-join-type-mismatch",
            Self::CardinalityJoinMismatch => "relationship-cardinality-join-mismatch",
            Self::ReverseCycle => "relationship-reverse-cycle",
            Self::ReverseNotDefining => "relationship-reverse-not-defining",
            Self::ReverseInconsistent => "relationship-reverse-inconsistent",
            Self::DefiningDuplicate => "relationship-defining-duplicate",
            Self::OrderOnToOne => "relationship-order-on-to-one",
            Self::OrderAttributeInvalid => "relationship-order-attribute-invalid",
        }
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
