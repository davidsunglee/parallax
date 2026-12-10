//! Read planning: an object query resolved against the model into the
//! statements a read runs, one level at a time, and the values its root
//! statement binds.

use std::num::NonZeroU64;
use std::sync::Arc;

use crate::error::{Error, ErrorKind};
use crate::model::{
    DomainModel, EntityId, EntityMetadata, MemberPosition, RelationshipMetadata, Spelled,
};
use crate::navigate::navigated;
use crate::neutral_type::NeutralType;
use crate::object_query::{IncludePath, ObjectQuery, OrderTerm, cap, ordering};
use crate::port::Bind;
use crate::predicate::{Field, Position, PredicateShape, Reach, Resolution, Selection};
use crate::relationship::Direction;
use crate::supported::plain;
use crate::value::Value;

/// An object query over one entity, resolved: what each of its statements'
/// text depends on, and the values its root statement binds apart from it.
#[derive(Debug, Clone, PartialEq)]
pub struct ReadPlan {
    /// The root level, then each Include Path level in plan order: the
    /// level at an index reads the include position of that index.
    levels: Arc<[Level]>,
    includes: Arc<IncludeTree>,
    limit: Option<u64>,
    operands: Vec<Bind>,
    /// Whether the read asks for at most one root, which it refuses to
    /// exceed before reading any level below the root.
    single: bool,
}

/// One statement of a read: the queried entity's, or an Include Path
/// level's, which reads the rows its parent level's rows relate to.
#[derive(Debug, PartialEq)]
pub(crate) struct Level {
    pub(crate) entity: EntityId,
    pub(crate) select: Selection,
    pub(crate) order: Arc<[OrderTerm]>,
    pub(crate) parent: Option<ParentJoin>,
}

/// How an Include Path level's rows relate to its parent level's: the
/// parent's member whose distinct values the level binds as one array of
/// `key_type`, the member of the level's rows that holds them, and whether
/// a parent row reaches many of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ParentJoin {
    pub(crate) level: usize,
    pub(crate) source: MemberPosition,
    pub(crate) target: MemberPosition,
    pub(crate) key_type: NeutralType,
    pub(crate) to_many: bool,
}

impl ReadPlan {
    /// The plan of `query` over `entity`.
    ///
    /// The query is diagnosed before the shape of any entity it reaches is
    /// judged, so a query the model refuses names its own rule whatever
    /// entities it reads.
    ///
    /// # Errors
    ///
    /// A [`ErrorKind::Usage`] error when the query's paths, operands or
    /// clauses are not ones the entity's members admit, or an entity it
    /// reaches or a feature it asks for is not one this read path can
    /// deliver yet.
    pub fn new(entity: EntityMetadata<'_>, query: ObjectQuery) -> Result<Self, Error> {
        let mut resolution = Resolution::default();
        let condition = query
            .predicate
            .resolve(Position::queried(entity), &mut resolution)?;
        let order = ordering(query.order_by, entity)?.into();
        let limit = cap(query.limit)?;
        let included = direct(&query.includes, entity)?;
        plain(entity)?;
        resolution
            .reached
            .iter()
            .try_for_each(|&reached| plain(entity.entity_by_id(reached)))?;
        included
            .iter()
            .try_for_each(|relationship| plain(relationship.target()))?;
        let root = Level {
            entity: entity.id(),
            select: navigated(condition, entity),
            order,
            parent: None,
        };
        let (levels, children): (Vec<Level>, Vec<Child>) = included
            .iter()
            .enumerate()
            .map(|(index, &relationship)| child(entity, relationship, position_id(index + 1)))
            .unzip();
        let positions: Vec<IncludePosition> = levels
            .iter()
            .map(|level| IncludePosition {
                entity: level.entity,
                children: Box::default(),
            })
            .collect();
        let root_position = IncludePosition {
            entity: entity.id(),
            children: children.into(),
        };
        Ok(Self {
            levels: std::iter::once(root).chain(levels).collect(),
            includes: Arc::new(IncludeTree(
                std::iter::once(root_position).chain(positions).collect(),
            )),
            limit,
            operands: resolution.binds,
            single: false,
        })
    }

    /// The plan reading at most one root: it reads two at most, or one
    /// where its own cap says so, which is enough to tell one from several,
    /// and it refuses several before reading any level below the root.
    #[must_use]
    pub fn at_most_one(self) -> Self {
        const TWO: NonZeroU64 = NonZeroU64::new(2).unwrap();
        Self {
            limit: Some(self.limit.map_or(TWO.get(), |limit| limit.min(TWO.get()))),
            single: true,
            ..self
        }
    }

    /// The include positions the read publishes, of which the root's is the
    /// first.
    #[must_use]
    pub fn includes(&self) -> &Arc<IncludeTree> {
        &self.includes
    }

    pub(crate) fn levels(&self) -> &[Level] {
        &self.levels
    }

    /// Whether the root statement caps its roots, with a bind of its own.
    pub(crate) fn limited(&self) -> bool {
        self.limit.is_some()
    }

    pub(crate) fn single(&self) -> bool {
        self.single
    }

    /// The root statement's binds, in its shape's bind order: the
    /// predicate's operands, then the cap.
    pub(crate) fn binds(&self) -> Vec<Bind> {
        self.operands
            .iter()
            .cloned()
            .chain(
                self.limit.map(|limit| {
                    Bind::Scalar(Value::Int64(i64::try_from(limit).unwrap_or(i64::MAX)))
                }),
            )
            .collect()
    }
}

/// The relationships `includes` follows directly from `entity`, each once,
/// in Relationship Identity order, once every path is diagnosed.
fn direct<'m>(
    includes: &[IncludePath],
    entity: EntityMetadata<'m>,
) -> Result<Vec<RelationshipMetadata<'m>>, Error> {
    let resolved = includes
        .iter()
        .map(|path| {
            let mut source = entity;
            path.segments
                .iter()
                .map(|segment| {
                    let relationship = segment.segment(source)?;
                    source = relationship.target();
                    Ok(relationship)
                })
                .collect::<Result<Vec<_>, Error>>()
        })
        .collect::<Result<Vec<_>, Error>>()?;
    let mut direct = Vec::with_capacity(includes.len());
    for (path, hops) in includes.iter().zip(resolved) {
        match hops.as_slice() {
            [] => {
                return Err(Error::new(
                    ErrorKind::Usage,
                    "query-clause-invalid",
                    "an Include Path follows at least one relationship, and this one follows none",
                ));
            }
            [relationship] => direct.push(*relationship),
            _ => {
                return Err(Error::new(
                    ErrorKind::Usage,
                    "query-feature-unsupported",
                    format!(
                        "the Include Path {} follows {} relationships, and Parallax fetches only \
                         a relationship of the queried entity yet",
                        spelled(path),
                        hops.len()
                    ),
                ));
            }
        }
    }
    direct.sort_by(|left, right| {
        (left.entity().identity(), left.name()).cmp(&(right.entity().identity(), right.name()))
    });
    direct.dedup_by_key(|relationship| relationship.id());
    Ok(direct)
}

/// The path's segments as its author spelled them.
fn spelled(path: &IncludePath) -> String {
    path.segments
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(" / ")
}

/// The level reading what `relationship` of the root `entity`'s rows
/// reaches, and its include position: one statement over
/// the distinct values of the root rows' join member, ordered as the
/// relationship declares.
fn child(
    entity: EntityMetadata<'_>,
    relationship: RelationshipMetadata<'_>,
    position: u32,
) -> (Level, Child) {
    let hop = Direction::of(entity, relationship);
    let target = relationship.target();
    let order = relationship
        .order_by()
        .map(|term| {
            let member = target.member_named(term.attribute().name());
            OrderTerm::new(
                target,
                member.unwrap_or_else(|| unreachable!()),
                term.direction(),
                term.nulls(),
            )
        })
        .collect();
    let level = Level {
        entity: target.id(),
        select: Selection::unjoined(PredicateShape::Membership {
            field: Field {
                reach: Reach::Row,
                member: hop.target_member(),
            },
            negated: false,
        }),
        order,
        parent: Some(ParentJoin {
            level: 0,
            source: hop.source(),
            target: hop.target_member(),
            key_type: entity.member(hop.source()).neutral_type(),
            to_many: hop.to_many(),
        }),
    };
    let included = Child {
        name: relationship.name().into(),
        position,
        to_many: hop.to_many(),
    };
    (level, included)
}

/// A position's id, which a read's tree holds far fewer of than `u32`
/// counts.
fn position_id(position: usize) -> u32 {
    u32::try_from(position).unwrap_or(u32::MAX)
}

/// The graph a read publishes: the queried entity's position, first, and
/// a position for each relationship an Include Path follows from one. A
/// relationship the tree holds no position for at a position is unloaded
/// there.
#[derive(Debug, PartialEq, Eq)]
pub struct IncludeTree(Box<[IncludePosition]>);

#[derive(Debug, PartialEq, Eq)]
struct IncludePosition {
    entity: EntityId,
    children: Box<[Child]>,
}

/// A relationship a position includes, and the position it reaches.
#[derive(Debug, PartialEq, Eq)]
struct Child {
    name: Arc<str>,
    position: u32,
    to_many: bool,
}

/// One relationship an include position includes: its name, the position
/// it reaches, and whether it reaches many entities there.
#[derive(Debug, Clone, Copy)]
pub struct Included<'t> {
    pub name: &'t Arc<str>,
    pub position: u32,
    pub to_many: bool,
}

impl IncludeTree {
    /// The tree of a read of `entity`'s rows that includes nothing.
    #[must_use]
    pub fn flat(entity: EntityId) -> Self {
        Self(Box::new([IncludePosition {
            entity,
            children: Box::default(),
        }]))
    }

    /// The entity whose rows the position holds.
    #[must_use]
    pub fn entity(&self, position: u32) -> EntityId {
        self.position(position).entity
    }

    /// Each relationship the position includes, in the order its edges are
    /// held.
    pub fn included(&self, position: u32) -> impl ExactSizeIterator<Item = Included<'_>> {
        self.position(position)
            .children
            .iter()
            .map(|child| Included {
                name: &child.name,
                position: child.position,
                to_many: child.to_many,
            })
    }

    /// The relationship named `name` that the position includes, and its
    /// index among the position's included relationships; none where the
    /// position leaves it unloaded.
    #[must_use]
    pub fn child(&self, position: u32, name: &str) -> Option<(usize, Included<'_>)> {
        self.included(position)
            .enumerate()
            .find(|(_, included)| &**included.name == name)
    }

    fn position(&self, position: u32) -> &IncludePosition {
        &self.0[position as usize]
    }
}

/// The entity a query's target spells, bare or canonical, which the model
/// must hold.
///
/// # Errors
///
/// A [`ErrorKind::Usage`] error when the model holds no such entity, or a
/// bare spelling names entities of several namespaces.
pub fn entity_named<'m>(model: &'m DomainModel, name: &str) -> Result<EntityMetadata<'m>, Error> {
    match model.entity_spelled(name) {
        Spelled::One(entity) => Ok(entity),
        Spelled::Ambiguous => Err(Error::new(
            ErrorKind::Usage,
            "reference-ambiguous-entity-name",
            format!("{name} names entities of several namespaces"),
        )),
        Spelled::Unknown => Err(Error::new(
            ErrorKind::Usage,
            "entity-not-in-model",
            format!("the model holds no entity {name}"),
        )),
    }
}

#[cfg(test)]
mod tests;
