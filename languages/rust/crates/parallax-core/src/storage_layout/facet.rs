//! The Storage Layout facet: each row-owning entity's columns in table order,
//! each naming what it holds, and the join from a member to its column.

use std::collections::HashMap;

use super::{Owner, owners};
use crate::inheritance::Families;
use crate::model::{
    Accepted, AttributeId, Candidate, CandidateDomainModel, EntityId, EntityMetadata,
    InheritanceMetadata, MemberPosition, Multiplicity, Name, ValueObjectId,
};
use crate::relationship::Endpoints;

/// A column's position in its entity's [`EntityLayout::columns`], which is
/// the position of its cell in every statement that reads the entity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SlotPosition(usize);

impl SlotPosition {
    pub(crate) fn new(position: usize) -> Self {
        Self(position)
    }

    #[must_use]
    pub fn index(self) -> usize {
        self.0
    }
}

/// Core's closed column tiers, in table order. Rust declares no audit
/// metadata, so its tier holds nothing and is not spelled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ColumnTier {
    Identity,
    Discriminator,
    Domain,
    Temporal,
    Document,
}

/// What a column holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlotContributor {
    /// The member at this position, in its own column.
    Attribute(MemberPosition),
    /// The top-level value object occurrence of this name, as a document.
    ValueObject(Name),
    /// The table-per-hierarchy tag.
    Discriminator,
    /// The structured column of a document storage policy.
    Document,
}

/// One physical column of an entity's table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColumnSlot {
    column: Name,
    tier: ColumnTier,
    contributor: SlotContributor,
    nullable: bool,
}

impl ColumnSlot {
    #[must_use]
    pub fn column(&self) -> &str {
        &self.column
    }

    #[must_use]
    pub fn tier(&self) -> ColumnTier {
        self.tier
    }

    #[must_use]
    pub fn contributor(&self) -> &SlotContributor {
        &self.contributor
    }

    /// Whether the column admits null: the effective physical nullability
    /// every table definition states.
    #[must_use]
    pub fn nullable(&self) -> bool {
        self.nullable
    }
}

/// Every row-owning entity's layout, by entity.
#[derive(Debug)]
pub(crate) struct StorageLayoutFacet {
    entities: Vec<Option<EntityLayoutData>>,
    /// Whether each entity is a mapping owner, whose declaration supplies a
    /// table.
    owners: Vec<bool>,
}

#[derive(Debug)]
struct EntityLayoutData {
    columns: Vec<ColumnSlot>,
    /// Each member's column, by member position; a document-resident member
    /// has none.
    slots: Vec<Option<SlotPosition>>,
}

/// One row-owning entity's columns in table order, as a `Copy` cursor over
/// the accepted model.
#[derive(Debug, Clone, Copy)]
pub struct EntityLayout<'m> {
    data: &'m EntityLayoutData,
}

impl<'m> EntityLayout<'m> {
    /// The columns the entity's rows carry, in table order.
    #[must_use]
    pub fn columns(&self) -> &'m [ColumnSlot] {
        &self.data.columns
    }

    /// The column that holds `member`, if it has one of its own.
    #[must_use]
    pub fn slot_of(&self, member: MemberPosition) -> Option<SlotPosition> {
        self.data.slots.get(member.index()).copied().flatten()
    }
}

impl<'m> EntityMetadata<'m, Accepted> {
    /// How the entity's rows are laid out, if it owns rows: absent for an
    /// abstract position of an inheritance family.
    #[must_use]
    pub fn layout(&self) -> Option<EntityLayout<'m>> {
        self.facets().layout.entities[self.id().index()]
            .as_ref()
            .map(|data| EntityLayout { data })
    }

    /// Whether the entity is a mapping owner: its declaration supplies a
    /// physical table, which a binding places.
    #[must_use]
    pub fn owns_table(&self) -> bool {
        self.facets().layout.owners[self.id().index()]
    }
}

/// A column claim before the stable partition by tier.
struct Claim {
    column: Name,
    tier: ColumnTier,
    contributor: Contributor,
    nullable: bool,
}

/// A claim's contributor, before it is expressed in one entity's members.
#[derive(Clone)]
enum Contributor {
    Attribute(AttributeId),
    /// A value object occurrence, by its declaration: disjoint siblings may
    /// each declare an occurrence of one name.
    ValueObject(ValueObjectId, Name),
    Discriminator,
    Document,
}

/// The facet of a candidate every Rule Set accepted.
pub(crate) fn compile<'m>(
    candidate: &'m CandidateDomainModel,
    families: &Families<'m>,
    endpoints: &Endpoints<'m>,
) -> StorageLayoutFacet {
    let groups = owners(candidate, families, endpoints);
    let mut layouts: HashMap<EntityId, EntityLayoutData> = groups
        .iter()
        .flat_map(|owner| {
            let claims = owner.ordered_claims();
            let row_owners: Vec<RowOwner<'_>> = owner
                .group
                .declarations
                .iter()
                .filter(|entity| owns_rows(entity))
                .map(|&entity| RowOwner::of(entity))
                .collect();
            row_owners
                .iter()
                .map(|row_owner| {
                    (
                        row_owner.entity.id(),
                        row_owner.layout(&claims, &row_owners),
                    )
                })
                .collect::<Vec<_>>()
        })
        .collect();
    StorageLayoutFacet {
        entities: candidate
            .entities()
            .map(|entity| layouts.remove(&entity.id()))
            .collect(),
        owners: candidate
            .entities()
            .map(|entity| groups.iter().any(|owner| owner.group.owner.is(&entity)))
            .collect(),
    }
}

type Entity<'m> = EntityMetadata<'m, Candidate>;

/// Whether rows of the entity are stored: it is standalone or a concrete
/// subtype.
fn owns_rows(entity: &Entity<'_>) -> bool {
    matches!(
        entity.inheritance(),
        None | Some(InheritanceMetadata::ConcreteSubtype { .. })
    )
}

impl Owner<'_> {
    /// The table's claims in table order: the declaration sequence partitioned
    /// stably by tier, the structured column last.
    fn ordered_claims(&self) -> Vec<Claim> {
        let axes: Vec<(AttributeId, AttributeId)> = self
            .group
            .root
            .declared_as_of_axes()
            .map(|axis| (axis.start().id(), axis.end().id()))
            .collect();
        let attributes = self.direct.iter().map(|attribute| {
            let id = attribute.id();
            let temporal = axes.iter().any(|&(start, end)| id == start || id == end);
            let tier = if attribute.is_primary_key() {
                ColumnTier::Identity
            } else if temporal {
                ColumnTier::Temporal
            } else if attribute.multiplicity() == Multiplicity::Many {
                ColumnTier::Document
            } else {
                ColumnTier::Domain
            };
            let in_key = attribute.is_primary_key() || axes.iter().any(|&(_, end)| id == end);
            Claim {
                column: attribute.column().to_owned().into(),
                tier,
                contributor: Contributor::Attribute(id),
                nullable: attribute.nullable() && !in_key,
            }
        });
        let value_objects = self
            .value_objects
            .iter()
            .filter(|_| self.document.is_none())
            .map(|value_object| Claim {
                column: value_object.column().to_owned().into(),
                tier: ColumnTier::Document,
                contributor: Contributor::ValueObject(
                    value_object.id(),
                    value_object.name().to_owned().into(),
                ),
                nullable: value_object.nullable(),
            });
        let tag = self.group.tag_column.map(|column| Claim {
            column: column.to_owned().into(),
            tier: ColumnTier::Discriminator,
            contributor: Contributor::Discriminator,
            nullable: false,
        });
        let document = self.document.map(|column| Claim {
            column: column.to_owned().into(),
            tier: ColumnTier::Document,
            contributor: Contributor::Document,
            nullable: false,
        });
        let mut claims: Vec<Claim> = attributes.chain(value_objects).chain(tag).collect();
        claims.sort_by_key(|claim| claim.tier);
        claims.into_iter().chain(document).collect()
    }
}

/// An entity whose rows the table stores, and its members by attribute.
struct RowOwner<'m> {
    entity: Entity<'m>,
    members: HashMap<AttributeId, MemberPosition>,
}

impl<'m> RowOwner<'m> {
    fn of(entity: Entity<'m>) -> Self {
        let members = entity
            .attributes()
            .enumerate()
            .map(|(position, attribute)| (attribute.id(), MemberPosition::new(position)))
            .collect();
        Self { entity, members }
    }

    fn holds(&self, contributor: &Contributor) -> bool {
        match contributor {
            Contributor::Attribute(id) => self.members.contains_key(id),
            Contributor::ValueObject(id, name) => self
                .entity
                .value_object(name)
                .is_some_and(|value_object| value_object.id() == *id),
            Contributor::Discriminator | Contributor::Document => true,
        }
    }

    /// The entity's columns: the claims that apply to it, in table order,
    /// each nullable where another row owner's rows leave it empty.
    fn layout(&self, claims: &[Claim], row_owners: &[RowOwner<'_>]) -> EntityLayoutData {
        let columns: Vec<ColumnSlot> = claims
            .iter()
            .filter(|claim| self.holds(&claim.contributor))
            .map(|claim| {
                let shared = row_owners
                    .iter()
                    .all(|other| other.holds(&claim.contributor));
                ColumnSlot {
                    column: claim.column.clone(),
                    tier: claim.tier,
                    contributor: match &claim.contributor {
                        Contributor::Attribute(id) => SlotContributor::Attribute(self.members[id]),
                        Contributor::ValueObject(_, name) => {
                            SlotContributor::ValueObject(name.clone())
                        }
                        Contributor::Discriminator => SlotContributor::Discriminator,
                        Contributor::Document => SlotContributor::Document,
                    },
                    nullable: claim.nullable || !shared,
                }
            })
            .collect();
        let mut slots = vec![None; self.members.len()];
        columns.iter().enumerate().for_each(|(position, slot)| {
            if let SlotContributor::Attribute(member) = slot.contributor {
                slots[member.index()] = Some(SlotPosition::new(position));
            }
        });
        EntityLayoutData { columns, slots }
    }
}
