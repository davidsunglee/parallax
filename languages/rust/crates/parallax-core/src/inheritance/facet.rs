//! The Inheritance facet: what an accepted model keeps of each family for
//! the reads and writes of its members.

use std::collections::HashMap;

use super::families::{Families, Family};
use crate::model::{
    Candidate, CandidateDomainModel, EntityId, EntityMetadata, IndexMetadata, InheritanceMetadata,
    InheritanceStrategy, Name,
};
use crate::value::Value;

/// The key under which every Wire node of a family participant carries its
/// concrete entity, which no stored member or tag may spell.
pub const WIRE_TYPE_KEY: &str = "_type";

/// Each participant's place in its family, by entity.
#[derive(Debug)]
pub(crate) struct InheritanceFacet {
    placements: Box<[Option<PlacementData>]>,
    families: Box<[FamilyData]>,
}

#[derive(Debug)]
struct FamilyData {
    /// The family's members, in canonical order.
    members: Box<[EntityId]>,
    /// The family's members in its declaration sequence: the order its
    /// members' columns take within a tier.
    declarations: Box<[EntityId]>,
}

#[derive(Debug)]
struct PlacementData {
    /// The family's place in [`InheritanceFacet::families`].
    family: usize,
    root: EntityId,
    /// The tag column of the table a table-per-hierarchy family shares.
    tag_column: Option<Name>,
    /// The concrete subtypes at or below the participant, in canonical
    /// order: the participant alone where it is concrete.
    concretes: Box<[EntityId]>,
    /// A concrete subtype's tag, where its family shares one table.
    tag: Option<Value>,
    /// A concrete subtype's canonical name, which its Wire nodes carry.
    wire_type: Option<Value>,
    /// A concrete subtype's variant spelling: its local name, or its
    /// canonical name where another concrete subtype of the family shares
    /// its local name.
    variant: Option<Name>,
}

/// An inheritance participant's place in its family.
#[derive(Clone, Copy)]
pub(crate) struct Placement<'m> {
    entity: EntityMetadata<'m>,
    data: &'m PlacementData,
}

impl<'m> Placement<'m> {
    pub(crate) fn root(&self) -> EntityMetadata<'m> {
        self.entity.entity_by_id(self.data.root)
    }

    /// Every member of the family, in canonical order.
    pub(crate) fn family(&self) -> impl Iterator<Item = EntityMetadata<'m>> + use<'m> {
        let entity = self.entity;
        entity.facets().inheritance.families[self.data.family]
            .members
            .iter()
            .map(move |&member| entity.entity_by_id(member))
    }

    /// The place of `declaring`, a member of the family, in its declaration
    /// sequence.
    #[expect(
        clippy::expect_used,
        reason = "every member of a family is in its declaration sequence"
    )]
    pub(crate) fn declaration_rank(&self, declaring: EntityId) -> usize {
        self.entity.facets().inheritance.families[self.data.family]
            .declarations
            .iter()
            .position(|&member| member == declaring)
            .expect("a family member is in its declaration sequence")
    }

    /// Whether the family stores every member's rows in its root's table.
    pub(crate) fn table_per_hierarchy(&self) -> bool {
        self.data.tag_column.is_some()
    }

    /// The tag column of the table the family shares.
    pub(crate) fn tag_column(&self) -> Option<&'m str> {
        self.data.tag_column.as_deref()
    }

    pub(crate) fn is_concrete(&self) -> bool {
        self.data.wire_type.is_some()
    }

    /// The concrete subtypes at or below the participant, in canonical
    /// order.
    pub(crate) fn concretes(&self) -> impl Iterator<Item = EntityMetadata<'m>> + use<'m> {
        let entity = self.entity;
        self.data
            .concretes
            .iter()
            .map(move |&concrete| entity.entity_by_id(concrete))
    }

    /// The tag a concrete subtype's rows carry in its family's shared
    /// table.
    pub(crate) fn tag(&self) -> Option<&'m Value> {
        self.data.tag.as_ref()
    }

    /// A concrete subtype's variant spelling, which names it where a
    /// statement states it.
    pub(crate) fn variant(&self) -> Option<&'m str> {
        self.data.variant.as_deref()
    }

    /// Whether a read's variant cell holding `name` names this concrete
    /// subtype: its tag, in the table its family shares, and otherwise its
    /// variant spelling, which each branch of a union over the family's
    /// tables projects.
    pub(crate) fn named(&self, name: &Value) -> bool {
        match &self.data.tag {
            Some(tag) => tag == name,
            None => matches!(name, Value::String(text) if self.variant() == Some(text.as_str())),
        }
    }
}

impl<'m> EntityMetadata<'m> {
    /// The entity's place in its inheritance family, if it has one.
    pub(crate) fn placement(&self) -> Option<Placement<'m>> {
        self.facets().inheritance.placements[self.id().index()]
            .as_ref()
            .map(|data| Placement {
                entity: *self,
                data,
            })
    }

    /// The concrete entities a read of the entity selects, in canonical
    /// order: the concrete subtypes at or below a family participant, and a
    /// standalone entity alone.
    pub fn concretes(&self) -> impl Iterator<Item = EntityMetadata<'m>> + use<'m> {
        let placement = self.placement();
        let standalone = placement.is_none().then_some(*self);
        placement
            .into_iter()
            .flat_map(|placement| placement.concretes())
            .chain(standalone)
    }

    /// Whether one table stores the rows of every concrete a read of the
    /// entity selects: it is standalone, its family shares one table, or it
    /// selects one concrete at most.
    pub(crate) fn reads_one_table(&self) -> bool {
        self.placement().is_none_or(|placement| {
            placement.table_per_hierarchy() || placement.concretes().nth(1).is_none()
        })
    }

    /// Whether the entity is an abstract position of an inheritance family:
    /// its root or an abstract subtype, which stores no rows of its own.
    pub(crate) fn is_abstract(&self) -> bool {
        self.placement()
            .is_some_and(|placement| !placement.is_concrete())
    }

    /// Every unique index the entity or one of its ancestors authored, each
    /// with the entity declaring it and its place among that entity's
    /// authored indices, which identify it: storage adds a temporal table's
    /// As-Of Axis ends to each, and none of them is part of a declared key.
    pub(crate) fn secondary_unique_keys(
        &self,
    ) -> impl Iterator<Item = (EntityId, usize, IndexMetadata<'m>)> + use<'m> {
        std::iter::successors(Some(*self), |entity| {
            entity
                .inheritance()
                .and_then(|inheritance| inheritance.parent())
        })
        .flat_map(|declaring| {
            declaring
                .authored_indices()
                .enumerate()
                .filter(|(_, index)| index.unique())
                .map(move |(position, index)| (declaring.id(), position, index))
        })
    }

    /// The root of the entity's family, or the entity itself outside one:
    /// the entity whose table and key identify its rows among every
    /// member's.
    pub(crate) fn family_root(&self) -> Self {
        self.placement().map_or(*self, |placement| placement.root())
    }

    /// The value a Wire node of the entity carries under
    /// [`WIRE_TYPE_KEY`]: its canonical name, where it is a concrete subtype.
    #[must_use]
    pub fn wire_type(&self) -> Option<&'m Value> {
        self.placement()
            .and_then(|placement| placement.data.wire_type.as_ref())
    }
}

/// The facet of the families `families` analysed, whose candidate formation
/// accepted.
pub(crate) fn compile(
    candidate: &CandidateDomainModel,
    families: &Families<'_>,
) -> InheritanceFacet {
    let mut placements: HashMap<EntityId, PlacementData> = families
        .families
        .iter()
        .enumerate()
        .flat_map(|(index, family)| placements(index, family))
        .collect();
    InheritanceFacet {
        placements: candidate
            .entities()
            .map(|entity| placements.remove(&entity.id()))
            .collect(),
        families: families
            .families
            .iter()
            .map(|family| FamilyData {
                members: family
                    .members
                    .iter()
                    .map(|member| member.entity.id())
                    .collect(),
                declarations: families
                    .declarations(family)
                    .iter()
                    .map(EntityMetadata::id)
                    .collect(),
            })
            .collect(),
    }
}

/// Every member's placement in `family`, the facet's family at `index`.
fn placements(index: usize, family: &Family<'_>) -> Vec<(EntityId, PlacementData)> {
    let tag_column = match family.strategy {
        InheritanceStrategy::TablePerHierarchy { tag_column } => Some(tag_column.clone()),
        InheritanceStrategy::TablePerConcreteSubtype => None,
    };
    let concretes: Vec<_> = family
        .members
        .iter()
        .filter(|member| member.is_concrete())
        .map(|member| member.entity)
        .collect();
    let shared_local_name = |concrete: EntityMetadata<'_, Candidate>| {
        concretes
            .iter()
            .filter(|other| other.identity().name() == concrete.identity().name())
            .nth(1)
            .is_some()
    };
    family
        .members
        .iter()
        .map(|member| {
            let tag = match member.inheritance {
                InheritanceMetadata::ConcreteSubtype { tag_value, .. } if tag_column.is_some() => {
                    tag_value.map(|tag| Value::String(tag.to_owned()))
                }
                _ => None,
            };
            let wire_type = member
                .is_concrete()
                .then(|| Value::String(member.entity.identity().to_string()));
            let variant = member.is_concrete().then(|| {
                let identity = member.entity.identity();
                Name::from(if shared_local_name(member.entity) {
                    identity.to_string()
                } else {
                    identity.name().to_owned()
                })
            });
            let data = PlacementData {
                family: index,
                root: family.root.id(),
                tag_column: tag_column.clone(),
                concretes: concretes
                    .iter()
                    .filter(|concrete| descends(**concrete, member.entity))
                    .map(EntityMetadata::id)
                    .collect(),
                tag,
                wire_type,
                variant,
            };
            (member.entity.id(), data)
        })
        .collect()
}

/// Whether `entity` is `ancestor` or reaches it through its parents.
fn descends(
    entity: EntityMetadata<'_, Candidate>,
    ancestor: EntityMetadata<'_, Candidate>,
) -> bool {
    std::iter::successors(Some(entity), |entity| {
        entity
            .inheritance()
            .and_then(|inheritance| inheritance.parent())
    })
    .any(|reached| reached.id() == ancestor.id())
}
