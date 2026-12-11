//! Read planning: an object query resolved against the model into the
//! statements a read runs, one level at a time, and the values its root
//! statement binds.

use std::num::NonZeroU64;
use std::ops::Range;
use std::sync::Arc;

use crate::error::{Error, ErrorKind};
use crate::model::{
    DomainModel, EntityId, EntityIdentity, EntityMetadata, MemberPosition, RelationshipMetadata,
    Spelled,
};
use crate::navigate::navigated;
use crate::neutral_type::NeutralType;
use crate::object_query::{IncludePath, ObjectQuery, OrderTerm, cap, ordering};
use crate::port::Bind;
use crate::predicate::{
    Comparison, Field, Operand, Path, Position, Predicate, PredicateShape, Reach, Resolution,
    Selection,
};
use crate::relationship::Direction;
use crate::supported::plain;
use crate::value::Value;

/// An object query over one entity, resolved: what each of its statements'
/// text depends on, and the values its root statement binds apart from it.
#[derive(Debug, Clone, PartialEq)]
pub struct ReadPlan {
    /// The root level, then each Include Path level in position order.
    levels: Arc<[Level]>,
    includes: Arc<IncludeTree>,
    limit: Option<u64>,
    operands: Vec<Bind>,
    delivery: Delivery,
    /// The queried entity's primary key member, the Continuation Order's
    /// last term.
    key: MemberPosition,
}

/// Which of the roots its query selects a read delivers.
#[derive(Debug, Clone, PartialEq)]
enum Delivery {
    /// Every one.
    Whole,
    /// The one root, which the read refuses to exceed before reading any
    /// level below the root.
    AtMostOne,
    /// The `size` roots of the Continuation Order after its first
    /// `offset`.
    Page { size: u64, offset: u64 },
    /// One page of a stream: the `size` roots of the Continuation Order
    /// after the root a continuation names, or from the first.
    Stream {
        size: u64,
        after: Option<Continuation>,
    },
}

/// Where a stream resumes: how many roots it delivered, and the coordinate
/// the database evaluated for the last of them, one carrier for each
/// Continuation Order term. A carrier is never decoded or admitted; it is
/// compared only by its own equality and bound back as it was read.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Continuation {
    pub(crate) delivered: u64,
    pub(crate) coordinate: Box<[Value]>,
}

/// What one placeholder run of a root statement binds from its plan, in
/// the order the statement's text places them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum RootBind {
    /// The predicate's operands.
    Operands,
    /// How many roots the statement reads: the cap, or a page's window.
    Rows,
    /// How many roots an offset page passes over.
    Offset,
    /// The carrier of a continuation's coordinate for the term at this
    /// index.
    Carrier(usize),
}

/// The window a page's root statement reads: `rows` roots after the first
/// `offset`, or for a stream page after its seek, of which it keeps at most
/// `kept`. A lookahead root past `kept` says another root follows the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PageRequest {
    rows: u64,
    offset: u64,
    kept: u64,
}

/// One statement of a read: the queried entity's, or an Include Path
/// level's, which reads the rows its parent position's rows relate to.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Level {
    pub(crate) entity: EntityId,
    pub(crate) select: Selection,
    pub(crate) order: Arc<[OrderTerm]>,
    pub(crate) parent: Option<ParentJoin>,
}

/// How an Include Path level's rows relate to its parent position's: the
/// parent's member whose distinct values the level binds as one array of
/// `key_type`, the member of the level's rows that holds them, and whether
/// a parent row reaches many of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ParentJoin {
    pub(crate) position: u32,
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
        let paths = canonical(&query.includes, entity)?;
        if let Some(clause) = query.unbuilt {
            return Err(clause.refusal());
        }
        plain(entity)?;
        resolution
            .reached
            .iter()
            .try_for_each(|&reached| plain(entity.entity_by_id(reached)))?;
        paths
            .iter()
            .flatten()
            .try_for_each(|hop| plain(hop.relationship.target()))?;
        let root = Level {
            entity: entity.id(),
            select: navigated(condition, entity),
            order,
            parent: None,
        };
        let (levels, includes) = planned(entity, root, &paths);
        let key = entity.key_members().next();
        Ok(Self {
            levels: levels.into(),
            includes: Arc::new(includes),
            limit,
            operands: resolution.binds,
            delivery: Delivery::Whole,
            key: key.unwrap_or_else(|| unreachable!()),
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
            delivery: Delivery::AtMostOne,
            ..self
        }
    }

    /// The plan reading one page: the `size` roots after the first `offset`
    /// in the Continuation Order, which is the query's Sort Keys followed
    /// by the primary key ascending, unless a Sort Key already orders by
    /// it. The query's cap bounds the page's window, and only the roots
    /// the page keeps reach any level below the root.
    ///
    /// # Errors
    ///
    /// A [`ErrorKind::Usage`] error for a page of no roots.
    pub fn paged(self, size: u64, offset: u64) -> Result<Self, Error> {
        if size == 0 {
            return Err(Error::new(
                ErrorKind::Usage,
                "query-clause-invalid",
                "a page holds at least one root, and this one holds none",
            ));
        }
        Ok(Self {
            delivery: Delivery::Page { size, offset },
            ..self.continuation_ordered()
        })
    }

    /// The plan reading a stream's first page: `size` roots in the
    /// Continuation Order, each captured with the coordinate the database
    /// evaluated for it, and one lookahead root past them that only the
    /// next page delivers. The query's cap bounds every page.
    ///
    /// # Errors
    ///
    /// A [`ErrorKind::Usage`] error for pages of no roots.
    pub fn streamed(self, size: u64) -> Result<Self, Error> {
        if size == 0 {
            return Err(Error::new(
                ErrorKind::Usage,
                "query-clause-invalid",
                "a stream's page holds at least one root, and this one holds none",
            ));
        }
        Ok(Self {
            delivery: Delivery::Stream { size, after: None },
            ..self.continuation_ordered()
        })
    }

    /// The plan reading the one row of `entity` whose key members hold
    /// `key`, in declaration order.
    pub(crate) fn addressed(entity: EntityMetadata<'_>, key: &[Value]) -> Result<Self, Error> {
        let addressed = entity
            .key_members()
            .zip(key)
            .map(|(member, value)| Predicate::Compare {
                operator: Comparison::Eq,
                subject: Path::named(entity.member(member).name()),
                operand: Operand::Managed(value.clone()),
            })
            .collect();
        Self::new(entity, ObjectQuery::filtered(Predicate::And(addressed)))
    }

    /// The plan of the stream page after the root `continuation` names.
    pub(crate) fn continued(mut self, continuation: Continuation) -> Self {
        if let Delivery::Stream { after, .. } = &mut self.delivery {
            *after = Some(continuation);
        }
        self
    }

    /// The plan whose root statement orders by the Continuation Order: the
    /// query's Sort Keys, then the primary key ascending unless a Sort Key
    /// already orders by it.
    fn continuation_ordered(self) -> Self {
        let root = &self.levels[0];
        let order = if root.order.iter().any(|term| term.member == self.key) {
            Arc::clone(&root.order)
        } else {
            root.order
                .iter()
                .copied()
                .chain([OrderTerm::ascending(self.key)])
                .collect()
        };
        let levels = std::iter::once(Level {
            order,
            ..root.clone()
        })
        .chain(self.levels[1..].iter().cloned())
        .collect();
        Self { levels, ..self }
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

    /// Whether the read refuses more than one root.
    pub(crate) fn single(&self) -> bool {
        self.delivery == Delivery::AtMostOne
    }

    /// Whether the read delivers one offset page.
    pub(crate) fn paged_delivery(&self) -> bool {
        matches!(self.delivery, Delivery::Page { .. })
    }

    /// Whether the read delivers one page of a stream.
    pub(crate) fn streamed_delivery(&self) -> bool {
        matches!(self.delivery, Delivery::Stream { .. })
    }

    /// Where a stream page resumes; none for a stream's first page and for
    /// a read that is no stream page.
    pub(crate) fn continuation(&self) -> Option<&Continuation> {
        match &self.delivery {
            Delivery::Stream { after, .. } => after.as_ref(),
            _ => None,
        }
    }

    /// Whether the read issues its root statement: a page starting at or
    /// past the query's cap reads nothing.
    pub(crate) fn reads_roots(&self) -> bool {
        self.page_request().is_none_or(|request| request.rows > 0)
    }

    /// How many of the `fetched` roots the root statement returned the read
    /// keeps: all but a page's lookahead root.
    pub(crate) fn kept(&self, fetched: usize) -> usize {
        self.page_request().map_or(fetched, |request| {
            usize::try_from(request.kept).map_or(fetched, |kept| fetched.min(kept))
        })
    }

    /// A page's window: its size and a lookahead root, or, where the cap
    /// leaves no more than a page after the roots before it, exactly that
    /// remainder.
    fn page_request(&self) -> Option<PageRequest> {
        let (size, preceding, offset) = match &self.delivery {
            Delivery::Page { size, offset } => (*size, *offset, *offset),
            Delivery::Stream { size, after } => {
                (*size, after.as_ref().map_or(0, |after| after.delivered), 0)
            }
            Delivery::Whole | Delivery::AtMostOne => return None,
        };
        let remainder = self.limit.map(|limit| limit.saturating_sub(preceding));
        let rows = match remainder {
            Some(remainder) if remainder <= size => remainder,
            _ => size.saturating_add(1),
        };
        Some(PageRequest {
            rows,
            offset,
            kept: size,
        })
    }

    /// The root statement's binds, as its text places them: `runs` names
    /// what each run of its placeholders binds.
    pub(crate) fn binds(&self, runs: &[RootBind]) -> Vec<Bind> {
        let count =
            |count: u64| Bind::Scalar(Value::Int64(i64::try_from(count).unwrap_or(i64::MAX)));
        let request = self.page_request();
        let mut binds = Vec::with_capacity(self.operands.len() + runs.len());
        for run in runs {
            match *run {
                RootBind::Operands => binds.extend(self.operands.iter().cloned()),
                RootBind::Rows => binds.push(count(
                    request.map_or(self.limit.unwrap_or(u64::MAX), |request| request.rows),
                )),
                RootBind::Offset => binds.push(count(request.map_or(0, |request| request.offset))),
                RootBind::Carrier(term) => {
                    let carrier = self
                        .continuation()
                        .map(|after| after.coordinate[term].clone());
                    binds.push(Bind::Scalar(carrier.unwrap_or_else(|| unreachable!())));
                }
            }
        }
        binds
    }
}

/// One relationship an Include Path follows, from the entity it has
/// reached.
#[derive(Clone, Copy)]
struct Hop<'m> {
    source: EntityMetadata<'m>,
    relationship: RelationshipMetadata<'m>,
    direction: Direction,
}

impl Hop<'_> {
    /// The relationship's identity, by which `m-object-query` orders and
    /// collapses Include Paths.
    fn identity(&self) -> (&EntityIdentity, &str) {
        (
            self.relationship.entity().identity(),
            self.relationship.name(),
        )
    }
}

/// The canonical Include Path set `includes` states from `entity`, once
/// every path is diagnosed: paths in Relationship Identity order, each
/// once, and none that is a prefix of another, which fetches it anyway.
fn canonical<'m>(
    includes: &[IncludePath],
    entity: EntityMetadata<'m>,
) -> Result<Vec<Vec<Hop<'m>>>, Error> {
    let resolved = includes
        .iter()
        .map(|path| {
            let mut source = entity;
            path.segments
                .iter()
                .map(|segment| {
                    let relationship = segment.segment(source)?;
                    let hop = Hop {
                        source,
                        relationship,
                        direction: Direction::of(source, relationship),
                    };
                    source = relationship.target();
                    Ok(hop)
                })
                .collect::<Result<Vec<_>, Error>>()
        })
        .collect::<Result<Vec<_>, Error>>()?;
    for (path, hops) in includes.iter().zip(&resolved) {
        if hops.is_empty() {
            return Err(Error::new(
                ErrorKind::Usage,
                "query-clause-invalid",
                "an Include Path follows at least one relationship, and this one follows none",
            ));
        }
        let past = hops.windows(2).position(|pair| {
            pair[1]
                .direction
                .returns_along(pair[1].relationship, pair[0].relationship)
        });
        if past.is_some_and(|back| back + 2 < hops.len()) {
            return Err(Error::new(
                ErrorKind::Usage,
                "deep-fetch-past-back-reference",
                format!(
                    "the Include Path {} continues past a relationship leading back to the \
                     object it came from, where a path ends",
                    spelled(path)
                ),
            ));
        }
    }
    let mut paths = resolved;
    paths.sort_by(|left, right| {
        left.iter()
            .map(Hop::identity)
            .cmp(right.iter().map(Hop::identity))
    });
    paths.dedup_by(|later, earlier| same(later, earlier));
    let extended = |path: &[Hop<'_>]| {
        paths
            .iter()
            .any(|longer| longer.len() > path.len() && same(&longer[..path.len()], path))
    };
    let maximal = paths.iter().map(|path| !extended(path)).collect::<Vec<_>>();
    Ok(paths
        .into_iter()
        .zip(maximal)
        .filter_map(|(path, maximal)| maximal.then_some(path))
        .collect())
}

/// Whether two paths follow the same relationships.
fn same(left: &[Hop<'_>], right: &[Hop<'_>]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .all(|(left, right)| left.relationship.id() == right.relationship.id())
}

/// The path's segments as its author spelled them.
fn spelled(path: &IncludePath) -> String {
    path.segments
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(" / ")
}

/// One position of the include tree while it is assembled: the hop that
/// reaches it from its parent, how deep it is, and the positions below it.
struct Branch<'m> {
    arrival: Option<(usize, Hop<'m>)>,
    depth: u32,
    back_reference: bool,
    children: Vec<usize>,
}

/// The levels and the include tree of the canonical `paths` from `entity`,
/// whose rows `root` reads. Paths sharing a prefix share its positions, and
/// a hop leading back to the object its path came from is a position read
/// by no level. Positions are numbered breadth first, so each level's
/// parent comes before it and the levels one hop deeper than another's
/// follow it together.
fn planned(
    entity: EntityMetadata<'_>,
    root: Level,
    paths: &[Vec<Hop<'_>>],
) -> (Vec<Level>, IncludeTree) {
    let mut branches = vec![Branch {
        arrival: None,
        depth: 0,
        back_reference: false,
        children: Vec::new(),
    }];
    for path in paths {
        path.iter().fold(0, |parent, hop| {
            let existing = branches[parent].children.iter().copied().find(|&child| {
                branches[child]
                    .arrival
                    .is_some_and(|(_, reached)| reached.relationship.id() == hop.relationship.id())
            });
            existing.unwrap_or_else(|| {
                let back_reference = branches[parent].arrival.is_some_and(|(_, arrival)| {
                    hop.direction
                        .returns_along(hop.relationship, arrival.relationship)
                });
                let branch = branches.len();
                branches.push(Branch {
                    arrival: Some((parent, *hop)),
                    depth: branches[parent].depth + 1,
                    back_reference,
                    children: Vec::new(),
                });
                branches[parent].children.push(branch);
                branch
            })
        });
    }
    let mut order: Vec<usize> = (0..branches.len()).collect();
    order.sort_by_key(|&branch| branches[branch].depth);
    let mut numbered = vec![0; branches.len()];
    for (position, &branch) in order.iter().enumerate() {
        numbered[branch] = position_id(position);
    }
    let mut levels = vec![root];
    let positions = order
        .iter()
        .map(|&branch| {
            let Branch {
                arrival,
                depth,
                back_reference,
                children,
            } = &branches[branch];
            let children = children
                .iter()
                .map(|&child| {
                    let (_, hop) = branches[child].arrival.unwrap_or_else(|| unreachable!());
                    Child {
                        name: hop.relationship.name().into(),
                        position: numbered[child],
                        to_many: hop.direction.to_many(),
                    }
                })
                .collect();
            let (entity, parent, source) = match arrival {
                None => (entity.id(), None, Source::Level(0)),
                Some((parent, hop)) => {
                    let siblings = &branches[*parent].children;
                    let included = siblings.iter().position(|&child| child == branch);
                    let included = included.unwrap_or_else(|| unreachable!());
                    let parent = (numbered[*parent], included);
                    let source = if *back_reference {
                        Source::BackReference
                    } else {
                        levels.push(child(*hop, parent.0));
                        Source::Level(levels.len() - 1)
                    };
                    (hop.relationship.target().id(), Some(parent), source)
                }
            };
            IncludePosition {
                entity,
                depth: *depth,
                parent,
                source,
                children,
            }
        })
        .collect();
    (levels, IncludeTree(positions))
}

/// The level reading what `hop` reaches from the rows of the position
/// `parent`: one statement over the distinct values of the parent rows'
/// join member, ordered as the relationship declares.
fn child(hop: Hop<'_>, parent: u32) -> Level {
    let Hop {
        source,
        relationship,
        direction,
    } = hop;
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
    Level {
        entity: target.id(),
        select: Selection::unjoined(PredicateShape::Membership {
            field: Field {
                reach: Reach::Row,
                member: direction.target_member(),
            },
            negated: false,
        }),
        order,
        parent: Some(ParentJoin {
            position: parent,
            source: direction.source(),
            target: direction.target_member(),
            key_type: source.member(direction.source()).neutral_type(),
            to_many: direction.to_many(),
        }),
    }
}

/// A position's id, which a read's tree holds far fewer of than `u32`
/// counts.
fn position_id(position: usize) -> u32 {
    u32::try_from(position).unwrap_or(u32::MAX)
}

/// The graph a read publishes: the queried entity's position, first, and
/// a position for each relationship an Include Path follows from one, each
/// position after its parent and the positions of one depth together. A
/// relationship the tree holds no position for at a position is unloaded
/// there.
#[derive(Debug, PartialEq, Eq)]
pub struct IncludeTree(Box<[IncludePosition]>);

#[derive(Debug, PartialEq, Eq)]
struct IncludePosition {
    entity: EntityId,
    depth: u32,
    /// The position whose rows reach this one's, and this position's
    /// relationship among those it includes.
    parent: Option<(u32, usize)>,
    source: Source,
    children: Box<[Child]>,
}

/// Where a position's rows come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Source {
    /// The level at this index reads them.
    Level(usize),
    /// Each is the row of the grandparent position that reached its parent
    /// row: the position follows the relationship back to it, and no level
    /// reads it.
    BackReference,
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
            depth: 0,
            parent: None,
            source: Source::Level(0),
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

    /// How many positions the tree holds.
    pub(crate) fn len(&self) -> u32 {
        position_id(self.0.len())
    }

    /// The positions below the root, one depth at a time.
    pub(crate) fn depths(&self) -> impl Iterator<Item = Range<u32>> + '_ {
        let mut start = 1;
        std::iter::from_fn(move || {
            (start < self.len()).then(|| {
                let depth = self.position(start).depth;
                let end = (start..self.len())
                    .find(|&position| self.position(position).depth != depth)
                    .unwrap_or(self.len());
                let range = start..end;
                start = end;
                range
            })
        })
    }

    /// The position above `position` and `position`'s relationship among
    /// those it includes; none for the root.
    pub(crate) fn parent(&self, position: u32) -> Option<(u32, usize)> {
        self.position(position).parent
    }

    pub(crate) fn source(&self, position: u32) -> Source {
        self.position(position).source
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
