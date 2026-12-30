//! Read planning: an object query resolved against the model into its
//! include tree, the fetches that fill each tree position, and the values
//! its root statement binds.

use std::mem;
use std::num::NonZeroU64;
use std::ops::Range;
use std::sync::Arc;

use crate::error::{Error, ErrorKind};
use crate::inheritance::{ConcreteSelection, Narrowing, resolve};
use crate::model::{
    DomainModel, EntityId, EntityIdentity, EntityLookup, EntityMetadata, FieldPosition,
    RelationshipMetadata, TemporalDimension, Temporality,
};
use crate::navigate::navigated;
use crate::object_key::ModelObjectKey;
use crate::object_query::{
    FieldSortKey, IncludePath, ObjectQuery, TemporalSelection, TemporalSelections, cap, ordering,
};
use crate::predicate::{
    Comparison, FieldPath, JoinedPredicate, OperandValue, Predicate, PredicateScope,
    PredicateShape, Resolution,
};
use crate::relationship::RelationshipNavigation;
use crate::row::FetchedCell;
use crate::temporal_read::{
    self, CoverageTerm, TemporalInterval, TemporalIntervals, TemporalPin, TemporalStance,
    axis_fields,
};
use crate::value::{Timestamp, Value};
use crate::wire::ScalarInput;

mod canonical;

/// An object query over one entity, resolved: its include tree, the
/// fetches that fill it, and the values its root statement binds apart from
/// them.
#[derive(Debug, Clone, PartialEq)]
pub struct ReadPlan {
    includes: Arc<IncludeTree>,
    /// Each fetch, numbered breadth first: the root's first, each after its
    /// parent, and the fetches of one depth together.
    fetches: Arc<[Fetch]>,
    limit: Option<u64>,
    operands: Vec<OperandValue>,
    /// The root's Temporal Selection of each dimension its entity declares,
    /// which every temporal term of its statements binds.
    temporal: TemporalSelections<Timestamp>,
    delivered_roots: DeliveredRoots,
    /// The terms the Continuation Order appends to the query's Sort Keys:
    /// the queried entity's primary key, then for a milestone set each
    /// As-Of Axis start, all ascending.
    appended_order: Arc<[FieldSortKey]>,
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
/// Continuation Order term, an axis end's as a bound and one the provider
/// cannot read as its field's type undecoded. A carrier is never admitted;
/// it is compared only by its own equality and bound back as it was read.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Continuation {
    pub(crate) delivered: u64,
    pub(crate) coordinate: Box<[FetchedCell]>,
}

/// The window a page's root statement reads: `rows` roots after the first
/// `offset`, or for a stream page after its seek, of which it delivers at
/// most `size`. A lookahead root past `size` says another root follows the
/// page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PageWindow {
    rows: u64,
    offset: u64,
    size: u64,
}

/// What a read asks the database for one tree position, which each fetch
/// of the position asks over its own parent keys: the concretes it selects,
/// the predicate its rows satisfy, for an included position the field
/// whose value must be among the values its parent's objects hold, and the
/// order its rows come in. It is part of the key its statement's text is
/// cached under, so it holds no value the statement binds.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct TreePositionFetch {
    pub(crate) selection: ConcreteSelection,
    pub(crate) predicate: JoinedPredicate,
    /// The navigation's target field, for an included position.
    pub(crate) parent_keys: Option<FieldPosition>,
    pub(crate) sort_keys: Arc<[FieldSortKey]>,
    /// The Temporal Selections its rows are read at, instants left out,
    /// from which each row its predicate reaches derives its own. Only the
    /// root's fetch holds a predicate, so those are always derived from the
    /// root's selections.
    pub(crate) temporal: TemporalSelections<()>,
}

/// One fetch filling a tree position: the statement reading what one
/// guarded path's navigation reaches from the entries its parent fetch
/// delivered. Paths of different guards reaching one view each take a
/// fetch of its shared position, and each fetch follows from the parent
/// entries its own path reached alone.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Fetch {
    pub(crate) tree_position: u32,
    /// The fetch whose entries this one follows from; none for the
    /// root's.
    pub(crate) parent: Option<u32>,
    /// The root concretes the fetch follows from, where its path's guard
    /// names fewer than the read selects. Only a fetch whose parent is the
    /// root's holds one: a deeper fetch's parent entries are already the
    /// guarded ones.
    pub(crate) guard: Option<Arc<[EntityId]>>,
    /// What the fetch asks the database; none at a back reference, whose
    /// objects are in hand once its parent is fetched, so it issues no
    /// statement.
    pub(crate) request: Option<TreePositionFetch>,
}

impl Fetch {
    /// Whether the fetch follows from a parent entry of `concrete`: whether
    /// it fills the relationship there, by the keys it reads from such
    /// entries or, at a back reference, with the objects already in hand.
    pub(crate) fn follows_from(&self, concrete: EntityId) -> bool {
        self.guard
            .as_ref()
            .is_none_or(|guard| guard.contains(&concrete))
    }
}

/// A query every clause of which the model admits, resolved.
struct JudgedQuery<'m> {
    selection: ConcreteSelection,
    predicate: PredicateShape,
    /// What the predicate's placeholders bind, in text order.
    operands: Vec<OperandValue>,
    sort_keys: Vec<FieldSortKey>,
    limit: Option<u64>,
    paths: Vec<ResolvedPath<'m>>,
    temporal: TemporalSelections<Timestamp>,
}

impl<'m> JudgedQuery<'m> {
    /// `query` over `entity`, or the refusal of its first clause the model
    /// does not admit. Where `resolution` respells the query, each clause
    /// but its Temporal Selections is left as its canonical document states
    /// it.
    fn of(
        entity: EntityMetadata<'m>,
        query: &mut ObjectQuery,
        resolution: &mut Resolution,
    ) -> Result<Self, Error> {
        let whole = ConcreteSelection::whole(entity);
        let selection = match &mut query.narrow_to {
            None => whole,
            Some(narrowing) => {
                let resolved = resolve(narrowing, entity, &whole.concretes, Narrowing::Position)?;
                resolution.respell_selection(narrowing, &resolved.alternatives);
                ConcreteSelection::authored(entity, resolved.concretes)
            }
        };
        let position = PredicateScope::queried(entity, Arc::clone(&selection.concretes));
        let predicate = query.predicate.resolve(&position, resolution)?;
        let sort_keys = ordering(&mut query.order_by, &position, resolution)?;
        let limit = cap(query.limit)?;
        let paths = diagnosed(&query.includes, entity, &selection)?;
        if resolution.respells {
            query.includes = canonical::includes(&paths);
        }
        Ok(Self {
            predicate,
            operands: mem::take(&mut resolution.binds),
            sort_keys,
            limit,
            paths: maximal(paths),
            temporal: temporal_read::complete(entity, mem::take(&mut query.temporal))?,
            selection,
        })
    }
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
    /// clauses are not ones the entity's fields admit, or an entity it
    /// reaches or a feature it asks for is not one this read path can
    /// deliver yet.
    pub fn new(entity: EntityMetadata<'_>, query: ObjectQuery) -> Result<Self, Error> {
        let plan = Self::resolved(entity, query)?;
        Ok(if plan.temporal.scans() {
            plan.continuation_ordered()
        } else {
            plan
        })
    }

    /// The plan of `query` over `entity`, its root in the query's own order.
    fn resolved(entity: EntityMetadata<'_>, mut query: ObjectQuery) -> Result<Self, Error> {
        let JudgedQuery {
            selection,
            predicate,
            operands,
            sort_keys,
            limit,
            paths,
            temporal,
        } = JudgedQuery::of(entity, &mut query, &mut Resolution::default())?;
        staged(&temporal, &paths)?;
        let dormant = selection.concretes.is_empty();
        let root = TreePositionFetch {
            selection,
            predicate: navigated(predicate, entity, temporal.shape()),
            parent_keys: None,
            sort_keys: sort_keys.into(),
            temporal: temporal.shape(),
        };
        let (fetches, includes) = planned(root, &paths, &temporal);
        Ok(Self {
            includes: Arc::new(includes.standing(entity, &temporal)),
            fetches: fetches.into(),
            limit,
            operands,
            appended_order: appended_order(entity, &temporal),
            temporal,
            delivered_roots: DeliveredRoots::All,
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
    /// by the primary key ascending and, for a milestone set, each As-Of
    /// Axis start ascending, Valid Time first, each unless a Sort Key
    /// already orders by it. The query's cap bounds the page's window, and
    /// only the roots the page may deliver, never its lookahead root, reach
    /// any tree position below the root.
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

    /// The plan reading the one row of `entity` whose key fields hold
    /// `key`, in declaration order: a temporal entity's current milestone,
    /// at the Valid-Time instant `valid_from` where the entity has Valid
    /// Time.
    pub(crate) fn addressed(
        entity: EntityMetadata<'_>,
        key: &[Value],
        valid_from: Option<Timestamp>,
    ) -> Result<Self, Error> {
        let addressed = entity
            .key_fields()
            .zip(key)
            .map(|(field, value)| Predicate::Compare {
                operator: Comparison::Eq,
                subject: FieldPath::named(entity.field(field).name()),
                operand: ScalarInput::Value(value.clone()),
            })
            .collect();
        let temporal = TemporalSelections {
            valid: valid_from.map(|instant| {
                TemporalSelection::AsOf(ScalarInput::Value(Value::Timestamp(instant)))
            }),
            tx: (entity.temporality() != Temporality::Nontemporal)
                .then_some(TemporalSelection::Latest),
        };
        Self::new(
            entity,
            ObjectQuery {
                temporal,
                ..ObjectQuery::filtered(Predicate::And(addressed))
            },
        )
    }

    /// The one flat read of the current coverage `terms` name, of the
    /// concrete `entity` by its key: each object's current milestones
    /// overlapping any of its Valid-Time windows, each window's start
    /// compared before its end and an open end compared not at all; or,
    /// with no Valid Time, each object's current milestone, by key
    /// equality for one object and key membership for several. A
    /// milestone is read whole however little of it a window reaches, in
    /// no order.
    ///
    /// # Errors
    ///
    /// A [`ErrorKind::Usage`] error where the entity is not one this read
    /// path delivers.
    pub(crate) fn coverage(
        entity: EntityMetadata<'_>,
        terms: &[CoverageTerm],
    ) -> Result<Self, Error> {
        let path = |field: FieldPosition| FieldPath::named(entity.field(field).name());
        let compared = |operator, field, value: Value| Predicate::Compare {
            operator,
            subject: path(field),
            operand: ScalarInput::Value(value),
        };
        let key_path = || FieldPath::named(entity.primary_key().name());
        let keyed = |key: &ModelObjectKey| Predicate::Compare {
            operator: Comparison::Eq,
            subject: key_path(),
            operand: ScalarInput::Value(key.values()[0].clone()),
        };
        let valid = axis_fields(entity).find(|axis| axis.dimension == TemporalDimension::ValidTime);
        // Each alternative a junction parenthesized, as only a group renders.
        let either = |mut alternatives: Vec<Predicate>| {
            if alternatives.len() == 1 {
                alternatives.remove(0)
            } else {
                Predicate::Or(
                    alternatives
                        .into_iter()
                        .map(|alternative| match alternative {
                            Predicate::And(_) => Predicate::Group(Box::new(alternative)),
                            alternative => alternative,
                        })
                        .collect(),
                )
            }
        };
        let conjoined = |mut conjuncts: Vec<Predicate>| {
            if conjuncts.len() == 1 {
                conjuncts.remove(0)
            } else {
                Predicate::And(conjuncts)
            }
        };
        let predicate = match valid {
            None => match terms {
                [term] => keyed(&term.key),
                terms => Predicate::Membership {
                    subject: key_path(),
                    operands: terms
                        .iter()
                        .map(|term| ScalarInput::Value(term.key.values()[0].clone()))
                        .collect(),
                    negated: false,
                },
            },
            Some(axis) => {
                let overlapping = |window: &TemporalInterval| {
                    let after = compared(
                        Comparison::GreaterThan,
                        axis.end,
                        Value::Timestamp(window.start()),
                    );
                    match window.end().instant() {
                        None => vec![after],
                        Some(end) => vec![
                            after,
                            compared(Comparison::LessThan, axis.start, Value::Timestamp(end)),
                        ],
                    }
                };
                let object = |term: &CoverageTerm| {
                    let windows = term.windows.as_deref().unwrap_or_default();
                    let overlap = match windows {
                        [window] => overlapping(window),
                        windows => vec![Predicate::Group(Box::new(either(
                            windows
                                .iter()
                                .map(|window| conjoined(overlapping(window)))
                                .collect(),
                        )))],
                    };
                    Predicate::And([keyed(&term.key)].into_iter().chain(overlap).collect())
                };
                either(terms.iter().map(object).collect())
            }
        };
        let temporal = TemporalSelections {
            valid: valid.map(|_| TemporalSelection::History),
            tx: Some(TemporalSelection::Latest),
        };
        Self::resolved(
            entity,
            ObjectQuery {
                temporal,
                ..ObjectQuery::filtered(predicate)
            },
        )
    }

    /// The plan of the stream page after the root `continuation` names.
    pub(crate) fn continued(mut self, continuation: Continuation) -> Self {
        if let DeliveredRoots::Stream { after, .. } = &mut self.delivered_roots {
            *after = Some(continuation);
        }
        self
    }

    /// The plan whose root statement orders by the Continuation Order: the
    /// query's Sort Keys, then each term it appends that no Sort Key
    /// already orders by. A milestone set reads in that order however it
    /// is delivered.
    fn continuation_ordered(self) -> Self {
        let root = self.root_fetch();
        let ordered = |field| root.sort_keys.iter().any(|key| key.field == field);
        let sort_keys = root
            .sort_keys
            .iter()
            .copied()
            .chain(
                self.appended_order
                    .iter()
                    .copied()
                    .filter(|term| !ordered(term.field)),
            )
            .collect();
        let fetches = std::iter::once(Fetch {
            request: Some(TreePositionFetch {
                sort_keys,
                ..root.clone()
            }),
            ..self.fetches[0].clone()
        })
        .chain(self.fetches[1..].iter().cloned())
        .collect();
        Self { fetches, ..self }
    }

    /// The tree positions the read publishes, of which the root's is the
    /// first.
    #[must_use]
    pub fn includes(&self) -> &Arc<IncludeTree> {
        &self.includes
    }

    /// The entity of `model`, which the plan was built against, that its roots
    /// are of.
    pub(crate) fn target<'m>(&self, model: &'m DomainModel) -> &'m EntityIdentity {
        model.entity_by_id(self.includes.entity(0)).identity()
    }

    /// Each fetch, the root's first, each after its parent, and the
    /// fetches of one depth together.
    pub(crate) fn fetches(&self) -> &[Fetch] {
        &self.fetches
    }

    pub(crate) fn fetch(&self, fetch: u32) -> &Fetch {
        &self.fetches[fetch as usize]
    }

    /// What the root's fetch, which every read has, asks the database.
    pub(crate) fn root_fetch(&self) -> &TreePositionFetch {
        let root = self.fetches[0].request.as_ref();
        root.unwrap_or_else(|| unreachable!())
    }

    /// The fetches below the root's, one depth at a time.
    pub(crate) fn fetch_depths(&self) -> impl Iterator<Item = Range<u32>> + '_ {
        let len = plan_index(self.fetches.len());
        let depth = |fetch: u32| self.includes.depth(self.fetch(fetch).tree_position);
        let mut start = 1;
        std::iter::from_fn(move || {
            (start < len).then(|| {
                let end = (start..len)
                    .find(|&fetch| depth(fetch) != depth(start))
                    .unwrap_or(len);
                let range = start..end;
                start = end;
                range
            })
        })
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
        !self.dormant && self.page_window().is_none_or(|window| window.rows > 0)
    }

    /// How many of the `returned` roots the root statement returned are
    /// within the read's page: all but its lookahead root, and every one
    /// where the read has no page. It counts alone: a stream may end at a
    /// root within its page, which only the roots' coordinates say.
    pub(crate) fn within_page(&self, returned: usize) -> usize {
        self.page_window().map_or(returned, |window| {
            usize::try_from(window.size).map_or(returned, |size| returned.min(size))
        })
    }

    /// A page's window: its size and a lookahead root, or, where the cap
    /// leaves no more than a page after the roots before it, exactly that
    /// remainder.
    fn page_window(&self) -> Option<PageWindow> {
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
        Some(PageWindow { rows, offset, size })
    }

    /// The predicate's operands, one for each placeholder its text writes,
    /// in text order.
    pub(crate) fn operands(&self) -> &[OperandValue] {
        &self.operands
    }

    /// The root's Temporal Selection on `dimension`, which a temporal term
    /// over that dimension binds.
    pub(crate) fn temporal_selection(
        &self,
        dimension: TemporalDimension,
    ) -> Option<&TemporalSelection<Timestamp>> {
        self.temporal.get(dimension)
    }

    /// How many roots the root statement reads: the cap, or a page's
    /// window.
    pub(crate) fn root_rows(&self) -> u64 {
        self.page_window()
            .map_or(self.limit.unwrap_or(u64::MAX), |window| window.rows)
    }

    /// How many roots an offset page's root statement passes over.
    pub(crate) fn root_offset(&self) -> u64 {
        self.page_window().map_or(0, |window| window.offset)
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

impl<'m> PathNavigation<'m> {
    /// The relationship's identity, by which `m-object-query` orders and
    /// collapses Include Paths.
    fn identity(&self) -> (&'m EntityIdentity, &'m str) {
        (
            self.relationship.entity().identity(),
            self.relationship.name(),
        )
    }
}

/// One relationship a resolved Include Path follows, and the concretes a
/// narrowing of its segment selects of the relationship's target, with the
/// entities the narrowing names.
struct SegmentNavigation<'m> {
    followed: PathNavigation<'m>,
    view: Option<Arc<[EntityId]>>,
    alternatives: Option<Vec<EntityMetadata<'m>>>,
}

impl SegmentNavigation<'_> {
    /// What tells the navigation apart from another from the same position:
    /// its relationship's identity, then its view's concretes.
    fn identity(&self) -> ((&EntityIdentity, &str), Option<&[EntityId]>) {
        (self.followed.identity(), self.view.as_deref())
    }

    /// Whether the two reach one view: one relationship, narrowed alike.
    fn same(&self, other: &Self) -> bool {
        self.followed.relationship.id() == other.followed.relationship.id()
            && self.view == other.view
    }
}

/// An Include Path resolved from the queried position: the root concretes
/// it is followed from, where a guard names fewer than the read selects,
/// the entities its guard names whatever they select, and its navigations.
struct ResolvedPath<'m> {
    guard: Option<Arc<[EntityId]>>,
    guard_alternatives: Option<Vec<EntityMetadata<'m>>>,
    navigations: Vec<SegmentNavigation<'m>>,
}

impl ResolvedPath<'_> {
    fn same(&self, other: &Self) -> bool {
        self.guard == other.guard && self.prefixed_by(other, self.navigations.len())
    }

    /// Whether `other`'s first `len` navigations, from the same guard, are
    /// this path's.
    fn prefixed_by(&self, other: &Self, len: usize) -> bool {
        self.guard == other.guard
            && other.navigations.len() == len
            && self.navigations.len() >= len
            && self
                .navigations
                .iter()
                .zip(&other.navigations)
                .all(|(navigation, other)| navigation.same(other))
    }
}

/// `path` followed from `entity`, whose read selects `selection`.
fn followed<'m>(
    path: &IncludePath,
    entity: EntityMetadata<'m>,
    selection: &ConcreteSelection,
) -> Result<ResolvedPath<'m>, Error> {
    let guard = path
        .applies_to
        .as_ref()
        .map(|guard| resolve(guard, entity, &selection.concretes, Narrowing::Position))
        .transpose()?;
    let (guard_alternatives, guard) = guard
        .map(|guard| (guard.alternatives, guard.concretes))
        .unzip();
    let mut source = PredicateScope::queried(
        entity,
        guard
            .clone()
            .unwrap_or_else(|| Arc::clone(&selection.concretes)),
    );
    let navigations = path
        .segments
        .iter()
        .map(|segment| {
            let relationship = segment.relationship.segment(&source)?;
            let target = relationship.target();
            let whole: Arc<[EntityId]> = target.concretes().map(|concrete| concrete.id()).collect();
            let view = segment
                .narrow_to
                .as_ref()
                .map(|narrowing| resolve(narrowing, target, &whole, Narrowing::RelationshipTarget))
                .transpose()?;
            let (alternatives, view) = view.map(|view| (view.alternatives, view.concretes)).unzip();
            source = PredicateScope::queried(target, view.clone().unwrap_or(whole));
            Ok(SegmentNavigation {
                followed: PathNavigation {
                    relationship,
                    navigation: relationship.navigation(),
                },
                view,
                alternatives,
            })
        })
        .collect::<Result<Vec<_>, Error>>()?;
    let guard = guard.filter(|guard| **guard != *selection.concretes);
    Ok(ResolvedPath {
        guard,
        guard_alternatives,
        navigations,
    })
}

/// Each path of `includes` followed from `entity`, whose read selects
/// `selection`, in the order they were written, once every one is
/// diagnosed.
fn diagnosed<'m>(
    includes: &[IncludePath],
    entity: EntityMetadata<'m>,
    selection: &ConcreteSelection,
) -> Result<Vec<ResolvedPath<'m>>, Error> {
    let resolved = includes
        .iter()
        .map(|path| followed(path, entity, selection))
        .collect::<Result<Vec<_>, Error>>()?;
    for (path, resolved) in includes.iter().zip(&resolved) {
        let navigations = &resolved.navigations;
        if navigations.is_empty() {
            return Err(Error::new(
                ErrorKind::Usage,
                "query-clause-invalid",
                "an Include Path follows at least one relationship, and this one follows none",
            ));
        }
        let past = navigations.windows(2).position(|pair| {
            pair[1]
                .followed
                .navigation
                .returns_along(pair[0].followed.navigation)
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
    Ok(resolved)
}

/// The canonical Include Path set `paths` states: paths in Relationship
/// Identity order, each once, and none that is a prefix of another from the
/// same guard, which fetches it anyway.
fn maximal<'m>(mut paths: Vec<ResolvedPath<'m>>) -> Vec<ResolvedPath<'m>> {
    paths.sort_by(|left, right| {
        left.navigations
            .iter()
            .map(SegmentNavigation::identity)
            .cmp(right.navigations.iter().map(SegmentNavigation::identity))
            .then_with(|| left.guard.cmp(&right.guard))
    });
    paths.dedup_by(|later, earlier| later.same(earlier));
    let extended = |path: &ResolvedPath<'m>| {
        paths.iter().any(|longer| {
            longer.navigations.len() > path.navigations.len()
                && longer.prefixed_by(path, path.navigations.len())
        })
    };
    let maximal = paths.iter().map(|path| !extended(path)).collect::<Vec<_>>();
    paths
        .into_iter()
        .zip(maximal)
        .filter_map(|(path, maximal)| maximal.then_some(path))
        .collect()
}

/// The path's segments as its author spelled them.
fn spelled(path: &IncludePath) -> String {
    path.segments
        .iter()
        .map(|segment| segment.relationship.to_string())
        .collect::<Vec<_>>()
        .join(" / ")
}

/// One fetch while the include tree is assembled: the navigation reaching
/// it from its parent fetch, the root concretes it is followed from, how
/// deep it is, whether its navigation leads back to the object its parent's
/// came from, and the fetches below it.
struct PendingFetch<'p, 'm> {
    arrival: Option<(usize, &'p SegmentNavigation<'m>)>,
    guard: Option<Arc<[EntityId]>>,
    depth: u32,
    back_reference: bool,
    children: Vec<usize>,
}

/// One tree position while the include tree is assembled: its parent and
/// the navigation reaching it from there, how deep it is, and the positions
/// below it.
struct PendingTreePosition<'p, 'm> {
    arrival: Option<(u32, &'p SegmentNavigation<'m>)>,
    depth: u32,
    children: Vec<u32>,
}

/// The fetches and the include tree of the canonical `paths` from the root
/// position `root` fetches. Paths sharing a prefix and a guard share its
/// fetches, and fetches reaching one view from one tree position share that
/// position whatever their guards, so a guard creates no view. A navigation
/// leading back to the object its path came from issues no statement.
/// Fetches and positions are each numbered breadth first, so each comes
/// after its parent and those one navigation deeper than another's follow
/// it together.
fn planned(
    root: TreePositionFetch,
    paths: &[ResolvedPath<'_>],
    temporal: &TemporalSelections<Timestamp>,
) -> (Vec<Fetch>, IncludeTree) {
    let pending = pending(paths);
    let mut order: Vec<usize> = (0..pending.len()).collect();
    order.sort_by_key(|&fetch| pending[fetch].depth);
    let mut numbered = vec![0; pending.len()];
    for (fetch, &pending_fetch) in order.iter().enumerate() {
        numbered[pending_fetch] = plan_index(fetch);
    }
    let mut positions = vec![PendingTreePosition {
        arrival: None,
        depth: 0,
        children: Vec::new(),
    }];
    let mut placed = vec![0; pending.len()];
    for &fetch in &order[1..] {
        let arrival = pending[fetch].arrival.as_ref();
        let (parent, navigation) = arrival.unwrap_or_else(|| unreachable!());
        let parent = placed[*parent];
        let existing = positions[parent as usize]
            .children
            .iter()
            .copied()
            .find(|&child| {
                positions[child as usize]
                    .arrival
                    .as_ref()
                    .is_some_and(|(_, reached)| reached.same(navigation))
            });
        placed[fetch] = existing.unwrap_or_else(|| {
            let position = plan_index(positions.len());
            positions.push(PendingTreePosition {
                arrival: Some((parent, navigation)),
                depth: pending[fetch].depth,
                children: Vec::new(),
            });
            positions[parent as usize].children.push(position);
            position
        });
    }
    let root_selection = root.selection.clone();
    let mut root = Some(root);
    let fetches = order
        .iter()
        .map(|&fetch| {
            let PendingFetch {
                arrival,
                guard,
                back_reference,
                ..
            } = &pending[fetch];
            let request = match arrival {
                None => root.take(),
                Some((_, navigation)) => (!back_reference).then(|| {
                    included_fetch(navigation, navigation_selection(navigation), temporal)
                }),
            };
            Fetch {
                tree_position: placed[fetch],
                parent: arrival.as_ref().map(|(parent, _)| numbered[*parent]),
                guard: guard.clone(),
                request,
            }
        })
        .collect();
    (fetches, assembled(&positions, &root_selection))
}

/// The include tree of the pending `positions`, whose root reads
/// `root_selection`.
fn assembled(
    positions: &[PendingTreePosition<'_, '_>],
    root_selection: &ConcreteSelection,
) -> IncludeTree {
    let tree_positions = positions
        .iter()
        .enumerate()
        .map(|(tree_position, position)| {
            let children = position
                .children
                .iter()
                .map(|&child| {
                    let arrival = positions[child as usize].arrival.as_ref();
                    let (_, navigation) = arrival.unwrap_or_else(|| unreachable!());
                    IncludedRelationship {
                        name: view_key(navigation).into(),
                        relationship: navigation.followed.relationship.name().into(),
                        view: navigation.view.clone(),
                        tree_position: child,
                        to_many: navigation.followed.navigation.to_many(),
                    }
                })
                .collect();
            let (selection, parent, arrived_by) = match &position.arrival {
                None => (root_selection.clone(), None, None),
                Some((parent, navigation)) => {
                    let siblings = &positions[*parent as usize].children;
                    let included = siblings
                        .iter()
                        .position(|&child| child == plan_index(tree_position));
                    (
                        navigation_selection(navigation),
                        Some((*parent, included.unwrap_or_else(|| unreachable!()))),
                        Some(navigation.followed.navigation),
                    )
                }
            };
            TreePosition {
                entity: selection.entity,
                selection,
                depth: position.depth,
                parent,
                arrived_by,
                children,
                stance: None,
            }
        })
        .collect::<Vec<_>>();
    IncludeTree(tree_positions.into())
}

/// The fetches `paths` share from the root's, each with the navigation
/// arriving at it from its parent fetch, unnumbered: a navigation extends
/// the fetch its parent already reached it by under the same guard.
fn pending<'p, 'm>(paths: &'p [ResolvedPath<'m>]) -> Vec<PendingFetch<'p, 'm>> {
    let mut pending = vec![PendingFetch {
        arrival: None,
        guard: None,
        depth: 0,
        back_reference: false,
        children: Vec::new(),
    }];
    for path in paths {
        path.navigations.iter().fold(0, |parent, navigation| {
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
                        .is_some_and(|(_, reached)| reached.same(navigation))
            });
            existing.unwrap_or_else(|| {
                let back_reference =
                    pending[parent]
                        .arrival
                        .as_ref()
                        .is_some_and(|(_, arrival)| {
                            navigation
                                .followed
                                .navigation
                                .returns_along(arrival.followed.navigation)
                        });
                let fetch = pending.len();
                pending.push(PendingFetch {
                    arrival: Some((parent, navigation)),
                    guard,
                    depth: pending[parent].depth + 1,
                    back_reference,
                    children: Vec::new(),
                });
                pending[parent].children.push(fetch);
                fetch
            })
        });
    }
    pending
}

/// What a navigation's view selects: every concrete of its relationship's
/// target, or the concretes its narrowing names, read as their one concrete
/// where it names one.
fn navigation_selection(navigation: &SegmentNavigation<'_>) -> ConcreteSelection {
    let target = navigation.followed.relationship.target();
    match navigation.view.as_deref() {
        None => ConcreteSelection::whole(target),
        Some(&[concrete]) => {
            ConcreteSelection::authored(target.entity_by_id(concrete), Arc::from([concrete]))
        }
        Some(concretes) => ConcreteSelection::authored(target, concretes.into()),
    }
}

/// The key a navigation's objects are published under: its relationship's
/// name, and for a narrowed view each selected concrete's variant spelling,
/// in canonical order.
fn view_key(navigation: &SegmentNavigation<'_>) -> String {
    let name = navigation.followed.relationship.name();
    let Some(view) = navigation.view.as_deref() else {
        return name.to_owned();
    };
    let target = navigation.followed.relationship.target();
    let variants = view
        .iter()
        .filter_map(|&concrete| target.entity_by_id(concrete).placement()?.variant())
        .collect::<Vec<_>>()
        .join(",");
    format!("{name}[{variants}]")
}

/// What a fetch asks for what `navigation` reaches from its parent fetch's
/// entries, of the concretes `selection` names: the rows whose target field
/// holds one of the values the parent objects' source field holds, at the
/// selections the root's `temporal` reach them at, ordered as the
/// relationship declares.
fn included_fetch(
    navigation: &SegmentNavigation<'_>,
    selection: ConcreteSelection,
    temporal: &TemporalSelections<Timestamp>,
) -> TreePositionFetch {
    let PathNavigation {
        relationship,
        navigation,
    } = navigation.followed;
    let target = relationship.target();
    let sort_keys = relationship
        .order_by()
        .map(|term| {
            let field = target.field_named(term.attribute().name());
            FieldSortKey::new(
                target,
                field.unwrap_or_else(|| unreachable!()),
                term.direction(),
                term.nulls(),
            )
        })
        .collect();
    TreePositionFetch {
        selection,
        predicate: JoinedPredicate::unjoined(PredicateShape::Constant(true)),
        parent_keys: Some(navigation.target_field()),
        sort_keys,
        temporal: temporal.reached(target).shape(),
    }
}

/// The terms the Continuation Order of a read of `entity` at `temporal`
/// appends to its Sort Keys: the primary key, and for a milestone set each
/// As-Of Axis start in canonical rank, pinned axes too, all ascending.
fn appended_order(
    entity: EntityMetadata<'_>,
    temporal: &TemporalSelections<Timestamp>,
) -> Arc<[FieldSortKey]> {
    let starts = axis_fields(entity)
        .filter(|_| temporal.scans())
        .map(|axis| axis.start);
    entity
        .key_fields()
        .take(1)
        .chain(starts)
        .map(|field| FieldSortKey::ascending(entity.id(), field))
        .collect()
}

/// Refuses what a read asks and this build does not execute yet: includes
/// beside a selection that scans milestones, the staged feature
/// `snapshot-history-includes`.
fn staged(
    temporal: &TemporalSelections<Timestamp>,
    paths: &[ResolvedPath<'_>],
) -> Result<(), Error> {
    if temporal.scans() && !paths.is_empty() {
        return Err(Error::new(
            ErrorKind::Usage,
            "query-feature-unsupported",
            "the query includes relationships beside a Temporal Selection that scans \
             milestones, the feature snapshot-history-includes, which Parallax does not \
             execute yet",
        ));
    }
    Ok(())
}

/// An index among a read's tree positions or fetches, which a read holds
/// far fewer of than `u32` counts.
fn plan_index(index: usize) -> u32 {
    u32::try_from(index).unwrap_or(u32::MAX)
}

/// The graph a read publishes: the queried entity's tree position, first,
/// and a tree position for each view an Include Path fills from one, each
/// position after its parent and the positions of one depth together.
/// Paths of different guards filling one view share its position. A
/// relationship is loaded at an entry where some fetch of the position it
/// reaches follows from that entry, and unloaded elsewhere; an entry
/// stands only for paths that the same fetches delivered, so what it shows
/// never depends on another root's path.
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
    /// Where the read of the position's objects stood on each dimension
    /// their entity declares; none for an entity with no As-Of Axis.
    stance: Option<TemporalStance>,
}

/// One relationship a tree position includes: the key its objects are
/// published under, the relationship it follows, the concretes a narrowing
/// of its view selects, the tree position it reaches, and whether it
/// reaches many entities there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IncludedRelationship {
    /// The relationship's name, followed for a narrowed view by its
    /// concretes' variant spellings in brackets.
    pub name: Arc<str>,
    pub relationship: Arc<str>,
    /// The concretes a narrowed view selects of the relationship's target.
    pub view: Option<Arc<[EntityId]>>,
    pub tree_position: u32,
    pub to_many: bool,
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
            stance: None,
        }]))
    }

    /// This tree with each position read where a read of `root` at
    /// `temporal` stands: the root at its own selections, and every other
    /// position at those the root's reach its entity at.
    fn standing(
        mut self,
        root: EntityMetadata<'_>,
        temporal: &TemporalSelections<Timestamp>,
    ) -> Self {
        self.0
            .iter_mut()
            .enumerate()
            .for_each(|(tree_position, position)| {
                position.stance = if tree_position == 0 {
                    TemporalStance::of(temporal)
                } else {
                    TemporalStance::of(&temporal.reached(root.entity_by_id(position.entity)))
                };
            });
        self
    }

    /// Where the read of an object at the tree position stood on each
    /// dimension its entity declares, its milestone holding `intervals`:
    /// core's Pin, which a read at another point selecting the same stored
    /// row still answers differently. Each root of a milestone-set read
    /// stands at its own milestone pin. None for an entity with no As-Of
    /// Axis.
    #[must_use]
    pub fn pin(
        &self,
        tree_position: u32,
        intervals: Option<&TemporalIntervals>,
    ) -> Option<TemporalPin> {
        self.tree_position(tree_position)
            .stance
            .and_then(|stance| stance.pin(intervals))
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

    /// The concretes the tree position's objects may be.
    pub(crate) fn selection(&self, tree_position: u32) -> &ConcreteSelection {
        &self.tree_position(tree_position).selection
    }

    /// The concretes the tree position's objects may be, which a narrowed
    /// view of several concretes selects beneath the entity it holds.
    #[must_use]
    pub fn concretes(&self, tree_position: u32) -> &[EntityId] {
        &self.selection(tree_position).concretes
    }

    /// How many tree positions the tree holds.
    pub(crate) fn len(&self) -> u32 {
        plan_index(self.0.len())
    }

    /// How many navigations below the root the tree position is.
    pub(crate) fn depth(&self, tree_position: u32) -> u32 {
        self.tree_position(tree_position).depth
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
    match model.lookup_entity(name) {
        EntityLookup::Found(entity) => Ok(entity),
        EntityLookup::Ambiguous => Err(Error::new(
            ErrorKind::Usage,
            "reference-ambiguous-entity-name",
            format!("{name} names entities of several namespaces"),
        )),
        EntityLookup::Unknown => Err(Error::new(
            ErrorKind::Usage,
            "entity-not-in-model",
            format!("the model holds no entity {name}"),
        )),
    }
}

#[cfg(test)]
mod tests;
