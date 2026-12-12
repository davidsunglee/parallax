//! Read planning: an object query resolved against the model into its
//! include tree, the fetch each tree position takes, and the values its
//! root statement binds.

use std::num::NonZeroU64;
use std::ops::Range;
use std::sync::Arc;

use crate::error::{Error, ErrorKind};
use crate::inheritance::{ConcreteSelection, Narrowing, resolve};
use crate::model::{
    DomainModel, EntityId, EntityIdentity, EntityMetadata, MemberPosition, RelationshipMetadata,
    Spelled,
};
use crate::navigate::navigated;
use crate::object_query::{IncludePath, MemberSortKey, ObjectQuery, cap, ordering};
use crate::port::Bind;
use crate::predicate::{
    Comparison, JoinedPredicate, Operand, Path, Predicate, PredicateScope, PredicateShape,
    Resolution,
};
use crate::relationship::RelationshipNavigation;
use crate::supported::read_root;
use crate::value::Value;

/// An object query over one entity, resolved: its include tree, what each
/// tree position's fetch depends on, and the values its root statement
/// binds apart from it.
#[derive(Debug, Clone, PartialEq)]
pub struct ReadPlan {
    includes: Arc<IncludeTree>,
    /// Each tree position's fetch, by tree position; none for a back
    /// reference, whose objects are in hand once its parent is fetched.
    position_fetches: Arc<[Option<TreePositionFetch>]>,
    limit: Option<u64>,
    operands: Vec<Bind>,
    delivered_roots: DeliveredRoots,
    /// The queried entity's primary key member, the Continuation Order's
    /// last term.
    key: MemberPosition,
    /// Whether the queried position is dormant: the model composes no
    /// concrete subtype at or below it, so no row can be one of its roots.
    dormant: bool,
}

/// Which of the roots its query selects a read delivers.
#[derive(Debug, Clone, PartialEq)]
enum DeliveredRoots {
    /// Every one.
    All,
    /// The one root, which the read refuses to exceed before fetching any
    /// tree position below the root.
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

/// The window a page's root statement reads: `rows` roots after the first
/// `offset`, or for a stream page after its seek, of which it keeps at most
/// `kept`. A lookahead root past `kept` says another root follows the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PageRequest {
    rows: u64,
    offset: u64,
    kept: u64,
}

/// What a read asks the database for one tree position: the concretes it
/// selects, the predicate its rows satisfy, for an included position the
/// member whose value must be among the values its parent's objects hold,
/// and the order its rows come in.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct TreePositionFetch {
    pub(crate) selection: ConcreteSelection,
    pub(crate) predicate: JoinedPredicate,
    /// The navigation's target member, for an included position.
    pub(crate) parent_keys: Option<MemberPosition>,
    pub(crate) sort_keys: Arc<[MemberSortKey]>,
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
        let whole = ConcreteSelection::whole(entity);
        let selection = match &query.narrow_to {
            None => whole,
            Some(narrowing) => ConcreteSelection::authored(
                entity,
                resolve(narrowing, entity, &whole.concretes, Narrowing::Position)?,
            ),
        };
        let position = PredicateScope::queried(entity, Arc::clone(&selection.concretes));
        let mut resolution = Resolution::default();
        let predicate = query.predicate.resolve(&position, &mut resolution)?;
        let sort_keys = ordering(query.order_by, &position)?.into();
        let limit = cap(query.limit)?;
        let paths = canonical(&query.includes, entity, &selection)?;
        if let Some(clause) = query.unbuilt {
            return Err(clause.refusal());
        }
        read_root(entity)?;
        resolution
            .reached
            .iter()
            .try_for_each(|&reached| read_root(entity.entity_by_id(reached)))?;
        paths
            .iter()
            .flat_map(|path| &path.hops)
            .try_for_each(|hop| read_root(hop.navigation.relationship.target()))?;
        let dormant = selection.concretes.is_empty();
        let root = TreePositionFetch {
            selection,
            predicate: navigated(predicate, entity),
            parent_keys: None,
            sort_keys,
        };
        let (position_fetches, includes) = planned(root, &paths);
        let key = entity.key_members().next();
        Ok(Self {
            includes: Arc::new(includes),
            position_fetches: position_fetches.into(),
            limit,
            operands: resolution.binds,
            delivered_roots: DeliveredRoots::All,
            key: key.unwrap_or_else(|| unreachable!()),
            dormant,
        })
    }

    /// The plan reading at most one root: it reads two at most, or one
    /// where its own cap says so, which is enough to tell one from several,
    /// and it refuses several before fetching any tree position below the
    /// root.
    #[must_use]
    pub fn at_most_one(self) -> Self {
        const TWO: NonZeroU64 = NonZeroU64::new(2).unwrap();
        Self {
            limit: Some(self.limit.map_or(TWO.get(), |limit| limit.min(TWO.get()))),
            delivered_roots: DeliveredRoots::AtMostOne,
            ..self
        }
    }

    /// The plan reading one page: the `size` roots after the first `offset`
    /// in the Continuation Order, which is the query's Sort Keys followed
    /// by the primary key ascending, unless a Sort Key already orders by
    /// it. The query's cap bounds the page's window, and only the roots
    /// the page keeps reach any tree position below the root.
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
            delivered_roots: DeliveredRoots::Page { size, offset },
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
            delivered_roots: DeliveredRoots::Stream { size, after: None },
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
        if let DeliveredRoots::Stream { after, .. } = &mut self.delivered_roots {
            *after = Some(continuation);
        }
        self
    }

    /// The plan whose root statement orders by the Continuation Order: the
    /// query's Sort Keys, then the primary key ascending unless a Sort Key
    /// already orders by it.
    fn continuation_ordered(self) -> Self {
        let root = self.root_fetch();
        let sort_keys = if root.sort_keys.iter().any(|key| key.member == self.key) {
            Arc::clone(&root.sort_keys)
        } else {
            root.sort_keys
                .iter()
                .copied()
                .chain([MemberSortKey::ascending(self.includes.entity(0), self.key)])
                .collect()
        };
        let position_fetches = std::iter::once(Some(TreePositionFetch {
            sort_keys,
            ..root.clone()
        }))
        .chain(self.position_fetches[1..].iter().cloned())
        .collect();
        Self {
            position_fetches,
            ..self
        }
    }

    /// The tree positions the read publishes, of which the root's is the
    /// first.
    #[must_use]
    pub fn includes(&self) -> &Arc<IncludeTree> {
        &self.includes
    }

    /// The fetch of the tree position `tree_position`; none for a back
    /// reference.
    pub(crate) fn fetch(&self, tree_position: u32) -> Option<&TreePositionFetch> {
        self.position_fetches[tree_position as usize].as_ref()
    }

    /// The root's fetch, which every read has.
    pub(crate) fn root_fetch(&self) -> &TreePositionFetch {
        self.fetch(0).unwrap_or_else(|| unreachable!())
    }

    /// Whether the root statement caps its roots, with a bind of its own.
    pub(crate) fn limited(&self) -> bool {
        self.limit.is_some()
    }

    /// Whether the read refuses more than one root.
    pub(crate) fn single(&self) -> bool {
        self.delivered_roots == DeliveredRoots::AtMostOne
    }

    /// Whether the read delivers one offset page.
    pub(crate) fn paged_delivery(&self) -> bool {
        matches!(self.delivered_roots, DeliveredRoots::Page { .. })
    }

    /// Whether the read delivers one page of a stream.
    pub(crate) fn streamed_delivery(&self) -> bool {
        matches!(self.delivered_roots, DeliveredRoots::Stream { .. })
    }

    /// Where a stream page resumes; none for a stream's first page and for
    /// a read that is no stream page.
    pub(crate) fn continuation(&self) -> Option<&Continuation> {
        match &self.delivered_roots {
            DeliveredRoots::Stream { after, .. } => after.as_ref(),
            _ => None,
        }
    }

    /// Whether the read issues its root statement: a read of a dormant
    /// position, and a page starting at or past the query's cap, read
    /// nothing.
    pub(crate) fn reads_roots(&self) -> bool {
        !self.dormant && self.page_request().is_none_or(|request| request.rows > 0)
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
        let (size, preceding, offset) = match &self.delivered_roots {
            DeliveredRoots::Page { size, offset } => (*size, *offset, *offset),
            DeliveredRoots::Stream { size, after } => {
                (*size, after.as_ref().map_or(0, |after| after.delivered), 0)
            }
            DeliveredRoots::All | DeliveredRoots::AtMostOne => return None,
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

    /// The predicate's operands, one for each placeholder its text writes,
    /// in text order.
    pub(crate) fn operands(&self) -> &[Bind] {
        &self.operands
    }

    /// How many roots the root statement reads: the cap, or a page's
    /// window.
    pub(crate) fn root_rows(&self) -> u64 {
        self.page_request()
            .map_or(self.limit.unwrap_or(u64::MAX), |request| request.rows)
    }

    /// How many roots an offset page's root statement passes over.
    pub(crate) fn root_offset(&self) -> u64 {
        self.page_request().map_or(0, |request| request.offset)
    }
}

/// One relationship an Include Path follows from the entity it has reached:
/// the declaration, and the navigation the model's relationship facet
/// answers for it.
#[derive(Clone, Copy)]
struct PathNavigation<'m> {
    relationship: RelationshipMetadata<'m>,
    navigation: RelationshipNavigation,
}

impl PathNavigation<'_> {
    /// The relationship's identity, by which `m-object-query` orders and
    /// collapses Include Paths.
    fn identity(&self) -> (&EntityIdentity, &str) {
        (
            self.relationship.entity().identity(),
            self.relationship.name(),
        )
    }
}

/// One relationship a resolved Include Path follows, and the concretes a
/// narrowing of its segment selects of the relationship's target.
#[derive(Clone)]
struct Hop<'m> {
    navigation: PathNavigation<'m>,
    view: Option<Arc<[EntityId]>>,
}

impl Hop<'_> {
    /// What tells the hop apart from another from the same position: its
    /// relationship's identity, then its view's concretes.
    fn identity(&self) -> ((&EntityIdentity, &str), Option<&[EntityId]>) {
        (self.navigation.identity(), self.view.as_deref())
    }

    fn same(&self, other: &Self) -> bool {
        self.navigation.relationship.id() == other.navigation.relationship.id()
            && self.view == other.view
    }
}

/// An Include Path resolved from the queried position: the root concretes
/// it is followed from, where a guard names fewer than the read selects,
/// and its hops.
#[derive(Clone)]
struct ResolvedPath<'m> {
    guard: Option<Arc<[EntityId]>>,
    hops: Vec<Hop<'m>>,
}

impl ResolvedPath<'_> {
    fn same(&self, other: &Self) -> bool {
        self.guard == other.guard && self.prefixed_by(other, self.hops.len())
    }

    /// Whether `other`'s first `len` hops, from the same guard, are this
    /// path's.
    fn prefixed_by(&self, other: &Self, len: usize) -> bool {
        self.guard == other.guard
            && other.hops.len() == len
            && self.hops.len() >= len
            && self
                .hops
                .iter()
                .zip(&other.hops)
                .all(|(hop, other)| hop.same(other))
    }
}

/// The canonical Include Path set `includes` states from `entity`, whose
/// read selects `selection`, once every path is diagnosed: paths in
/// Relationship Identity order, each once, and none that is a prefix of
/// another from the same guard, which fetches it anyway.
fn canonical<'m>(
    includes: &[IncludePath],
    entity: EntityMetadata<'m>,
    selection: &ConcreteSelection,
) -> Result<Vec<ResolvedPath<'m>>, Error> {
    let resolved = includes
        .iter()
        .map(|path| -> Result<ResolvedPath<'m>, Error> {
            let guard = path
                .applies_to
                .as_ref()
                .map(|guard| resolve(guard, entity, &selection.concretes, Narrowing::Position))
                .transpose()?;
            let mut source = PredicateScope::queried(
                entity,
                guard
                    .clone()
                    .unwrap_or_else(|| Arc::clone(&selection.concretes)),
            );
            let hops = path
                .segments
                .iter()
                .map(|segment| {
                    let relationship = segment.relationship.segment(&source)?;
                    let target = relationship.target();
                    let whole: Arc<[EntityId]> =
                        target.concretes().map(|concrete| concrete.id()).collect();
                    let view = segment
                        .narrow_to
                        .as_ref()
                        .map(|narrowing| {
                            resolve(narrowing, target, &whole, Narrowing::RelationshipTarget)
                        })
                        .transpose()?;
                    source = PredicateScope::queried(target, view.clone().unwrap_or(whole));
                    Ok(Hop {
                        navigation: PathNavigation {
                            relationship,
                            navigation: relationship.navigation(),
                        },
                        view,
                    })
                })
                .collect::<Result<Vec<_>, Error>>()?;
            let guard = guard.filter(|guard| **guard != *selection.concretes);
            Ok(ResolvedPath { guard, hops })
        })
        .collect::<Result<Vec<_>, Error>>()?;
    for (path, resolved) in includes.iter().zip(&resolved) {
        let navigations = &resolved.hops;
        if navigations.is_empty() {
            return Err(Error::new(
                ErrorKind::Usage,
                "query-clause-invalid",
                "an Include Path follows at least one relationship, and this one follows none",
            ));
        }
        let past = navigations.windows(2).position(|pair| {
            pair[1]
                .navigation
                .navigation
                .returns_along(pair[0].navigation.navigation)
        });
        if past.is_some_and(|back| back + 2 < navigations.len()) {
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
        left.hops
            .iter()
            .map(Hop::identity)
            .cmp(right.hops.iter().map(Hop::identity))
            .then_with(|| left.guard.cmp(&right.guard))
    });
    paths.dedup_by(|later, earlier| later.same(earlier));
    let extended = |path: &ResolvedPath<'m>| {
        paths.iter().any(|longer| {
            longer.hops.len() > path.hops.len() && longer.prefixed_by(path, path.hops.len())
        })
    };
    let maximal = paths.iter().map(|path| !extended(path)).collect::<Vec<_>>();
    Ok(paths
        .into_iter()
        .zip(maximal)
        .filter_map(|(path, maximal)| maximal.then_some(path))
        .collect())
}

/// The path's segments as its author spelled them.
fn spelled(path: &IncludePath) -> String {
    path.segments
        .iter()
        .map(|segment| segment.relationship.to_string())
        .collect::<Vec<_>>()
        .join(" / ")
}

/// One tree position while the include tree is assembled: the hop that
/// reaches it from its parent, the root concretes it is followed from, how
/// deep it is, and the positions below it.
struct PendingTreePosition<'m> {
    arrival: Option<(usize, Hop<'m>)>,
    guard: Option<Arc<[EntityId]>>,
    depth: u32,
    back_reference: bool,
    children: Vec<usize>,
}

/// The fetch of each tree position and the include tree of the canonical
/// `paths` from the root position `root` fetches. Paths sharing
/// a prefix and a guard share its positions, and a navigation leading back
/// to the object its path came from is a position with no fetch. Positions
/// are numbered breadth first, so each position's parent comes before it
/// and the positions one navigation deeper than another's follow it
/// together.
fn planned(
    root: TreePositionFetch,
    paths: &[ResolvedPath<'_>],
) -> (Vec<Option<TreePositionFetch>>, IncludeTree) {
    let pending = pending(paths);
    let mut order: Vec<usize> = (0..pending.len()).collect();
    order.sort_by_key(|&position| pending[position].depth);
    let mut numbered = vec![0; pending.len()];
    for (tree_position, &position) in order.iter().enumerate() {
        numbered[position] = tree_position_id(tree_position);
    }
    let root_selection = root.selection.clone();
    let mut root = Some(root);
    let (fetches, tree_positions) = order
        .iter()
        .map(|&position| {
            let PendingTreePosition {
                arrival,
                depth,
                back_reference,
                children,
                ..
            } = &pending[position];
            let children = children
                .iter()
                .map(|&child| {
                    let arrival = pending[child].arrival.as_ref();
                    let (_, hop) = arrival.unwrap_or_else(|| unreachable!());
                    IncludedRelationship {
                        name: view_key(hop).into(),
                        relationship: hop.navigation.relationship.name().into(),
                        view: hop.view.clone(),
                        guard: pending[child].guard.clone(),
                        tree_position: numbered[child],
                        to_many: hop.navigation.navigation.to_many(),
                    }
                })
                .collect();
            let (selection, parent, arrived_by, fetch) = match arrival {
                None => (root_selection.clone(), None, None, root.take()),
                Some((parent, hop)) => {
                    let siblings = &pending[*parent].children;
                    let included = siblings.iter().position(|&child| child == position);
                    let included = included.unwrap_or_else(|| unreachable!());
                    let selection = hop_selection(hop);
                    let fetch = (!back_reference).then(|| included_fetch(hop, selection.clone()));
                    (
                        selection,
                        Some((numbered[*parent], included)),
                        Some(hop.navigation.navigation),
                        fetch,
                    )
                }
            };
            let tree_position = TreePosition {
                entity: selection.entity,
                selection,
                depth: *depth,
                parent,
                arrived_by,
                children,
            };
            (fetch, tree_position)
        })
        .unzip::<_, _, Vec<_>, Vec<_>>();
    (fetches, IncludeTree(tree_positions.into()))
}

/// The positions `paths` share from the root, each with the hop arriving
/// at it from its parent, unnumbered: a hop extends the position its
/// parent already reached it by under the same guard.
fn pending<'m>(paths: &[ResolvedPath<'m>]) -> Vec<PendingTreePosition<'m>> {
    let mut pending = vec![PendingTreePosition {
        arrival: None,
        guard: None,
        depth: 0,
        back_reference: false,
        children: Vec::new(),
    }];
    for path in paths {
        path.hops.iter().fold(0, |parent, hop| {
            let guard = if parent == 0 {
                path.guard.clone()
            } else {
                None
            };
            let existing = pending[parent].children.iter().copied().find(|&child| {
                pending[child].guard == guard
                    && pending[child]
                        .arrival
                        .as_ref()
                        .is_some_and(|(_, reached)| reached.same(hop))
            });
            existing.unwrap_or_else(|| {
                let back_reference =
                    pending[parent]
                        .arrival
                        .as_ref()
                        .is_some_and(|(_, arrival)| {
                            hop.navigation
                                .navigation
                                .returns_along(arrival.navigation.navigation)
                        });
                let position = pending.len();
                pending.push(PendingTreePosition {
                    arrival: Some((parent, hop.clone())),
                    guard,
                    depth: pending[parent].depth + 1,
                    back_reference,
                    children: Vec::new(),
                });
                pending[parent].children.push(position);
                position
            })
        });
    }
    pending
}

/// What a hop's view selects: every concrete of its relationship's target,
/// or the concretes its narrowing names, read as their one concrete where
/// it names one.
fn hop_selection(hop: &Hop<'_>) -> ConcreteSelection {
    let target = hop.navigation.relationship.target();
    match hop.view.as_deref() {
        None => ConcreteSelection::whole(target),
        Some(&[concrete]) => {
            ConcreteSelection::authored(target.entity_by_id(concrete), Arc::from([concrete]))
        }
        Some(concretes) => ConcreteSelection::authored(target, concretes.into()),
    }
}

/// The key a hop's objects are published under: its relationship's name,
/// and for a narrowed view each selected concrete's variant spelling, in
/// canonical order.
fn view_key(hop: &Hop<'_>) -> String {
    let name = hop.navigation.relationship.name();
    let Some(view) = hop.view.as_deref() else {
        return name.to_owned();
    };
    let target = hop.navigation.relationship.target();
    let variants = view
        .iter()
        .filter_map(|&concrete| target.entity_by_id(concrete).placement()?.variant())
        .collect::<Vec<_>>()
        .join(",");
    format!("{name}[{variants}]")
}

/// The fetch of what `hop` reaches from its parent position's objects, of
/// the concretes `selection` names: the rows whose target member holds one
/// of the values the parent objects' source member holds, ordered as the
/// relationship declares.
fn included_fetch(hop: &Hop<'_>, selection: ConcreteSelection) -> TreePositionFetch {
    let PathNavigation {
        relationship,
        navigation,
    } = hop.navigation;
    let target = relationship.target();
    let sort_keys = relationship
        .order_by()
        .map(|term| {
            let member = target.member_named(term.attribute().name());
            MemberSortKey::new(
                target,
                member.unwrap_or_else(|| unreachable!()),
                term.direction(),
                term.nulls(),
            )
        })
        .collect();
    TreePositionFetch {
        selection,
        predicate: JoinedPredicate::unjoined(PredicateShape::Constant(true)),
        parent_keys: Some(navigation.target_member()),
        sort_keys,
    }
}

/// A tree position's index, which a read's tree holds far fewer of than
/// `u32` counts.
fn tree_position_id(tree_position: usize) -> u32 {
    u32::try_from(tree_position).unwrap_or(u32::MAX)
}

/// The graph a read publishes: the queried entity's tree position, first,
/// and a tree position for each relationship an Include Path follows from
/// one, each position after its parent and the positions of one depth
/// together. A relationship the tree holds no position for at a position
/// is unloaded there.
#[derive(Debug, PartialEq, Eq)]
pub struct IncludeTree(Box<[TreePosition]>);

#[derive(Debug, PartialEq, Eq)]
struct TreePosition {
    entity: EntityId,
    /// The concretes the position's objects may be.
    selection: ConcreteSelection,
    depth: u32,
    /// The position whose objects reach this one's, and this position's
    /// relationship among those it includes.
    parent: Option<(u32, usize)>,
    /// The navigation from the parent position's entity that reaches this
    /// position; none for the root.
    arrived_by: Option<RelationshipNavigation>,
    children: Box<[IncludedRelationship]>,
}

/// One relationship a tree position includes: the key its objects are
/// published under, the relationship it follows, the concretes a narrowing
/// of its view and a guard of its sources select, the tree position it
/// reaches, and whether it reaches many entities there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IncludedRelationship {
    /// The relationship's name, followed for a narrowed view by its
    /// concretes' variant spellings in brackets.
    pub name: Arc<str>,
    pub relationship: Arc<str>,
    /// The concretes a narrowed view selects of the relationship's target.
    pub view: Option<Arc<[EntityId]>>,
    /// The concretes of the parent position whose objects the relationship
    /// is followed from, where it is not followed from every one of them.
    pub guard: Option<Arc<[EntityId]>>,
    pub tree_position: u32,
    pub to_many: bool,
}

impl IncludedRelationship {
    /// Whether the relationship is followed from an object of `concrete`.
    #[must_use]
    pub fn follows_from(&self, concrete: EntityId) -> bool {
        self.guard
            .as_ref()
            .is_none_or(|guard| guard.contains(&concrete))
    }
}

impl IncludeTree {
    /// The tree of a read of `entity` that includes nothing.
    #[must_use]
    pub fn flat(entity: EntityMetadata<'_>) -> Self {
        Self(Box::new([TreePosition {
            entity: entity.id(),
            selection: ConcreteSelection::whole(entity),
            depth: 0,
            parent: None,
            arrived_by: None,
            children: Box::default(),
        }]))
    }

    /// The entity whose objects the tree position holds.
    #[must_use]
    pub fn entity(&self, tree_position: u32) -> EntityId {
        self.tree_position(tree_position).entity
    }

    /// Each relationship the tree position includes, in the order its
    /// related entries are held.
    pub fn included(
        &self,
        tree_position: u32,
    ) -> impl ExactSizeIterator<Item = &IncludedRelationship> {
        self.tree_position(tree_position).children.iter()
    }

    /// The relationship published as `name` that the tree position
    /// includes for its objects of `concrete`, and its index among the
    /// position's included relationships; none where the position leaves
    /// it unloaded for them.
    #[must_use]
    pub fn child(
        &self,
        tree_position: u32,
        name: &str,
        concrete: EntityId,
    ) -> Option<(usize, &IncludedRelationship)> {
        self.included(tree_position)
            .enumerate()
            .find(|(_, included)| &*included.name == name && included.follows_from(concrete))
    }

    /// The concretes the tree position's objects may be.
    pub(crate) fn selection(&self, tree_position: u32) -> &ConcreteSelection {
        &self.tree_position(tree_position).selection
    }

    /// How many tree positions the tree holds.
    pub(crate) fn len(&self) -> u32 {
        tree_position_id(self.0.len())
    }

    /// The tree positions below the root, one depth at a time.
    pub(crate) fn depths(&self) -> impl Iterator<Item = Range<u32>> + '_ {
        let mut start = 1;
        std::iter::from_fn(move || {
            (start < self.len()).then(|| {
                let depth = self.tree_position(start).depth;
                let end = (start..self.len())
                    .find(|&position| self.tree_position(position).depth != depth)
                    .unwrap_or(self.len());
                let range = start..end;
                start = end;
                range
            })
        })
    }

    /// The tree position above `tree_position` and `tree_position`'s
    /// relationship among those it includes; none for the root.
    pub(crate) fn parent(&self, tree_position: u32) -> Option<(u32, usize)> {
        self.tree_position(tree_position).parent
    }

    /// The navigation reaching `tree_position` from its parent; none for
    /// the root.
    pub(crate) fn arrived_by(&self, tree_position: u32) -> Option<RelationshipNavigation> {
        self.tree_position(tree_position).arrived_by
    }

    fn tree_position(&self, tree_position: u32) -> &TreePosition {
        &self.0[tree_position as usize]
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
