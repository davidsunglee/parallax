//! SQL: the one renderer of every statement's text from its shape and the
//! model, and the bounded cache that renders each shape once per root.

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::fmt::Write as _;
use std::num::NonZeroUsize;
use std::sync::Arc;

use crate::cache::LruCache;
use crate::concurrency::ReadLock;
use crate::database_binding::ResolvedBinding;
use crate::dialect::{Dialect, NullOrder};
use crate::model::{
    DomainModel, EntityId, EntityMetadata, MemberPosition, NullPlacement, SortDirection,
};
use crate::object_query::OrderTerm;
use crate::planned_step::{Bound, PlannedStep};
use crate::predicate::{Comparison, Field, PredicateShape, Quantifier, Reach, Selection};
use crate::read_planning::{Level, ReadPlan, RootBind};
use crate::relationship::Direction;
use crate::storage_layout::{ColumnSlot, SlotContributor, SlotPosition};
use crate::value::Value;

/// Everything a statement's text depends on, and nothing else: a read's
/// lock is resolved before its shape exists.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum StatementShape {
    Read {
        entity: EntityId,
        select: Selection,
        order: Arc<[OrderTerm]>,
        window: Window,
        lock: ReadLock,
    },
    /// Opens rows holding these members.
    Insert {
        entity: EntityId,
        present: Box<[MemberPosition]>,
        rows: Rows,
    },
    /// Assigns these members of the rows it addresses.
    Update {
        entity: EntityId,
        assigned: Box<[MemberPosition]>,
        address: Address,
    },
    /// Removes the rows it addresses.
    Delete { entity: EntityId, address: Address },
}

/// Which of the rows a read selects its statement returns.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum Window {
    /// Every one.
    Whole,
    /// The first ones, up to a cap it binds.
    Limit,
    /// Those past an offset, up to a count, binding the count and then the
    /// offset.
    LimitOffset,
    /// A stream page: up to a count, each row with the coordinate its
    /// ordering evaluated, and after the first page only those past a
    /// coordinate whose carriers are null where `seek` says.
    Stream { seek: Option<Box<[bool]>> },
}

/// How many rows an insert opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Rows {
    /// One, from a value for each column.
    One,
    /// Any number, from an array of each column's values.
    Many,
}

/// The rows an update or a delete addresses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Address {
    /// The row a key addresses, where the version member a gate names holds
    /// the version the write observed.
    Key { gate: Option<MemberPosition> },
    /// The rows a set of keys addresses, bound as an array of the key
    /// column's values: formation accepts an entity of one key member.
    Keys,
}

impl StatementShape {
    /// The shape of `plan`'s root statement, taking the lock `lock`.
    pub(crate) fn read(plan: &ReadPlan, lock: ReadLock) -> Self {
        let window = if plan.streamed_delivery() {
            Window::Stream {
                seek: plan.continuation().map(|after| {
                    after
                        .coordinate
                        .iter()
                        .map(|carrier| *carrier == Value::Null)
                        .collect()
                }),
            }
        } else if plan.paged_delivery() {
            Window::LimitOffset
        } else if plan.limited() {
            Window::Limit
        } else {
            Window::Whole
        };
        Self::level(&plan.levels()[0], window, lock)
    }

    /// The shape of the statement reading `level`, returning `window` of its
    /// rows and taking the lock `lock`.
    pub(crate) fn level(level: &Level, window: Window, lock: ReadLock) -> Self {
        Self::Read {
            entity: level.entity,
            select: level.select.clone(),
            order: Arc::clone(&level.order),
            window,
            lock,
        }
    }

    /// The shape of the statement `step` runs as.
    pub(crate) fn of(step: &PlannedStep, entity: EntityMetadata<'_>) -> Self {
        let entity_id = entity.id();
        let (rows, address) = if step.is_collapsed() {
            (Rows::Many, Address::Keys)
        } else {
            let gate = step.gate(entity).map(|(version, _)| version);
            (Rows::One, Address::Key { gate })
        };
        match step {
            PlannedStep::Insert { .. } => Self::Insert {
                entity: entity_id,
                present: step.members(),
                rows,
            },
            PlannedStep::Update { .. } => Self::Update {
                entity: entity_id,
                assigned: step
                    .members()
                    .iter()
                    .copied()
                    .filter(|member| !entity.member(*member).is_primary_key())
                    .collect(),
                address,
            },
            PlannedStep::Delete { .. } => Self::Delete {
                entity: entity_id,
                address,
            },
        }
    }
}

/// A shape's text, the cell of each member of the entity a read returns and
/// of each coordinate a stream page captures, and what each placeholder
/// binds.
#[derive(Debug)]
pub(crate) struct StatementTemplate {
    sql: Arc<str>,
    /// Each member's cell, in member order: the member's slot taken through
    /// the inverse of the select list, which projects slots in its own order.
    member_cells: Box<[usize]>,
    /// The cell capturing each Continuation Order term's coordinate, in
    /// term order; none but a stream page's.
    coordinate_cells: Box<[usize]>,
    /// What each of a write's placeholders binds, in order.
    bound: Box<[Bound]>,
    /// What each run of a root read's placeholders binds from its plan, in
    /// order.
    read_binds: Box<[RootBind]>,
}

impl StatementTemplate {
    pub(crate) fn bound(&self) -> &[Bound] {
        &self.bound
    }

    pub(crate) fn read_binds(&self) -> &[RootBind] {
        &self.read_binds
    }

    pub(crate) fn coordinate_cells(&self) -> &[usize] {
        &self.coordinate_cells
    }

    pub(crate) fn sql(&self) -> &Arc<str> {
        &self.sql
    }

    pub(crate) fn member_cells(&self) -> &[usize] {
        &self.member_cells
    }
}

/// One root's rendered statements, by shape.
#[derive(Debug)]
pub(crate) struct StatementCache(LruCache<StatementShape, StatementTemplate>);

impl StatementCache {
    pub(crate) fn new(capacity: NonZeroUsize) -> Self {
        Self(LruCache::new(capacity))
    }

    /// The template of `shape`, rendered against the model and binding on
    /// the shape's first use.
    pub(crate) fn template(
        &self,
        shape: &StatementShape,
        model: &DomainModel,
        binding: &ResolvedBinding,
    ) -> Arc<StatementTemplate> {
        self.0
            .get_or_insert(shape, || render(shape, model, binding))
    }
}

/// The statement of `shape`, against its entity's resolved table.
fn render(
    shape: &StatementShape,
    model: &DomainModel,
    binding: &ResolvedBinding,
) -> StatementTemplate {
    match shape {
        StatementShape::Read {
            entity,
            select,
            order,
            window,
            lock,
        } => render_read(
            model,
            model.entity_by_id(*entity),
            Clauses {
                select,
                order,
                window,
                lock: *lock,
            },
            binding,
        ),
        StatementShape::Insert {
            entity,
            present,
            rows,
        } => render_write(
            Write::Insert(present, *rows),
            model.entity_by_id(*entity),
            binding,
        ),
        StatementShape::Update {
            entity,
            assigned,
            address,
        } => render_write(
            Write::Update(assigned, *address),
            model.entity_by_id(*entity),
            binding,
        ),
        StatementShape::Delete { entity, address } => render_write(
            Write::Delete(*address),
            model.entity_by_id(*entity),
            binding,
        ),
    }
}

/// What a read's statement says past its select list.
#[derive(Clone, Copy)]
struct Clauses<'s> {
    select: &'s Selection,
    order: &'s [OrderTerm],
    window: &'s Window,
    lock: ReadLock,
}

/// What a stream page's statement adds after the query's own condition.
#[derive(Clone, Copy)]
enum Continued<'s> {
    /// Nothing: a read from the first root.
    Start,
    /// The seek after a coordinate whose carriers are null where it says.
    After(&'s [bool]),
    /// The leading term's nulls alone, which a seek's range leaves out.
    NullTail,
}

/// The prefix of the result alias each captured coordinate takes.
const CAPTURE: &str = "parallax_seek_";

/// A read selects every column of the entity's layout, in table order, and
/// adds its clauses in their fixed order: the joins its condition shares,
/// `where`, `order by`, `limit`, `offset` and the lock. A stream page also
/// selects the coordinate of each Continuation Order term, and a page after
/// the first conjoins its seek with the query's condition. Where that seek
/// starts at a non-null leading carrier whose nulls the ordering places
/// last, its range leaves them out, so a second arm reads them and the two
/// arms are ordered and capped as one.
fn render_read<'m>(
    model: &'m DomainModel,
    entity: EntityMetadata<'m>,
    clauses: Clauses<'_>,
    binding: &'m ResolvedBinding,
) -> StatementTemplate {
    let layout = entity.layout();
    let columns = layout.map_or(&[][..], |layout| layout.columns());
    let captures = match clauses.window {
        Window::Stream { .. } => capture_aliases(model, clauses.order.len()),
        Window::Whole | Window::Limit | Window::LimitOffset => Vec::new(),
    };
    let arm = |continued| render_arm(model, entity, clauses, binding, (&captures, continued));
    let (sql, read_binds) = match clauses.window {
        Window::Stream { seek: Some(nulls) }
            if !nulls[0] && nulls_last(entity, &clauses.order[0], binding.dialect()) =>
        {
            let (ordinary, mut binds) = arm(Continued::After(nulls));
            let (tail, tail_binds) = arm(Continued::NullTail);
            binds.extend(tail_binds);
            binds.push(RootBind::Rows);
            let dialect = binding.dialect();
            let cells = columns
                .iter()
                .map(|slot| dialect.quote(slot.column()).into_owned())
                .chain(captures.iter().cloned())
                .map(|cell| format!("u.{cell}"))
                .collect::<Vec<_>>()
                .join(", ");
            let order = clauses
                .order
                .iter()
                .zip(&captures)
                .map(|(term, alias)| {
                    let nullable = entity.member(term.member).nullable();
                    ordering(&format!("u.{alias}"), term, nullable, dialect)
                })
                .collect::<Vec<_>>()
                .join(", ");
            let sql = format!(
                "select {cells} from (({ordinary}) union all ({tail})) u order by {order} limit ?"
            );
            (sql, binds)
        }
        Window::Stream { seek: Some(nulls) } => arm(Continued::After(nulls)),
        _ => arm(Continued::Start),
    };
    let member_cells = entity
        .attributes()
        .enumerate()
        .map(|(position, _)| {
            let slot = layout.and_then(|layout| layout.slot_of(MemberPosition::new(position)));
            slot.map_or_else(|| unreachable!(), SlotPosition::index)
        })
        .collect();
    StatementTemplate {
        sql: sql.into(),
        member_cells,
        coordinate_cells: (columns.len()..columns.len() + captures.len()).collect(),
        bound: Box::default(),
        read_binds: read_binds.into(),
    }
}

/// One `select` of a read, which projects every column of the entity's
/// layout in table order, then each coordinate `captures` names, and what
/// each run of its placeholders binds.
fn render_arm<'m>(
    model: &'m DomainModel,
    entity: EntityMetadata<'m>,
    clauses: Clauses<'_>,
    binding: &'m ResolvedBinding,
    (captures, continued): (&[String], Continued<'_>),
) -> (String, Vec<RootBind>) {
    let text = Text {
        model,
        binding,
        aliases: Cell::new(0),
        identifiers: RefCell::default(),
    };
    let root = text.row(entity);
    let columns = entity.layout().map_or(&[][..], |layout| layout.columns());
    let (joins, rows) = text.joins(clauses.select, root);
    let cells = (0..columns.len())
        .map(|slot| text.slot(root, SlotPosition::new(slot)))
        .chain(
            clauses
                .order
                .iter()
                .zip(captures)
                .map(|(term, alias)| format!("{} {alias}", text.column(root, term.member))),
        )
        .collect::<Vec<_>>()
        .join(", ");
    let mut sql = format!("select {cells} from {}{joins}", text.source(root));
    let mut binds = vec![RootBind::Operands];
    let seek = match continued {
        Continued::Start => None,
        Continued::After(nulls) => Some(text.seek(root, clauses.order, nulls, &mut binds)),
        Continued::NullTail => Some(format!(
            "{} is null",
            text.column(root, clauses.order[0].member)
        )),
    };
    let condition = (clauses.select.condition != PredicateShape::Constant(true)).then(|| {
        let scoped = Scoped {
            rows: &rows,
            selection: clauses.select,
        };
        let condition = text.term(&clauses.select.condition, &scoped);
        if seek.is_some() && disjunctive(&clauses.select.condition) {
            format!("({condition})")
        } else {
            condition
        }
    });
    let conditions: Vec<String> = condition.into_iter().chain(seek).collect();
    if !conditions.is_empty() {
        let _ = write!(sql, " where {}", conditions.join(" and "));
    }
    if !clauses.order.is_empty() {
        let terms: Vec<String> = clauses
            .order
            .iter()
            .map(|term| {
                ordering(
                    &text.column(root, term.member),
                    term,
                    entity.member(term.member).nullable(),
                    binding.dialect(),
                )
            })
            .collect();
        let _ = write!(sql, " order by {}", terms.join(", "));
    }
    match clauses.window {
        Window::Whole => {}
        Window::Limit | Window::Stream { .. } => {
            sql.push_str(" limit ?");
            binds.push(RootBind::Rows);
        }
        Window::LimitOffset => {
            sql.push_str(" limit ? offset ?");
            binds.extend([RootBind::Rows, RootBind::Offset]);
        }
    }
    if clauses.lock == ReadLock::Shared {
        let _ = write!(sql, " for share of {}", root.alias);
    }
    (numbered(&sql, &text.identifiers.borrow()), binds)
}

/// The result alias of each of `count` captured coordinates: the first
/// `parallax_seek_N` names from `N = 0` that no column of the model spells,
/// so a coordinate never shares a result key with a column a read returns.
fn capture_aliases(model: &DomainModel, count: usize) -> Vec<String> {
    let reserved: HashSet<&str> = model
        .entities()
        .filter_map(|entity| entity.layout())
        .flat_map(|layout| layout.columns().iter().map(ColumnSlot::column))
        .collect();
    (0..)
        .map(|index| format!("{CAPTURE}{index}"))
        .filter(|alias| !reserved.contains(alias.as_str()))
        .take(count)
        .collect()
}

/// Whether the ordering a read emits places the nulls of `term` last: its
/// authored placement for a nullable member, whose term states it where it
/// differs from the dialect's, and the dialect's own for any other member,
/// whose term states none whatever the storage holds.
fn nulls_last(entity: EntityMetadata<'_>, term: &OrderTerm, dialect: &Dialect) -> bool {
    if entity.member(term.member).nullable() {
        return term.nulls == NullPlacement::NullsLast;
    }
    match dialect.null_order() {
        NullOrder::Largest => term.direction == SortDirection::Ascending,
    }
}

/// Whether `shape` renders with an `or` outside any parentheses, which an
/// `and` beside it would re-associate.
fn disjunctive(shape: &PredicateShape) -> bool {
    match shape {
        PredicateShape::Or(_) => true,
        PredicateShape::And(operands) => operands.iter().any(disjunctive),
        _ => false,
    }
}

/// The marker opening a table alias where its table source introduces it.
const SOURCE: char = '\u{1}';
/// The marker opening a table alias where a column or a lock names it.
const REFERENCE: char = '\u{2}';
/// The marker opening the place of an identifier the binding supplies.
const IDENTIFIER: char = '\u{4}';
/// The marker closing any of them.
const CLOSE: char = '\u{3}';

/// A table alias while its statement is written. A scalar subquery's
/// select list precedes its own table source, so an alias takes its number
/// only once the whole text exists: `t0`, `t1`, .. in the order the table
/// sources appear.
#[derive(Clone, Copy)]
struct Alias(usize);

impl std::fmt::Display for Alias {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{REFERENCE}{}{CLOSE}", self.0)
    }
}

/// The place of the binding's identifier at this index while its statement
/// is written: a raw identifier may hold any marker character, so it joins
/// the text only as its aliases are numbered.
#[derive(Clone, Copy)]
struct Identifier(usize);

impl std::fmt::Display for Identifier {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{IDENTIFIER}{}{CLOSE}", self.0)
    }
}

/// A piece of a statement's text while its aliases are numbered.
enum Piece<'s> {
    Text(&'s str),
    Source(&'s str),
    Reference(&'s str),
}

/// `sql` with each alias marker replaced by its number in source order, and
/// each identifier's place by the identifier.
fn numbered(sql: &str, identifiers: &[Cow<'_, str>]) -> String {
    let mut pieces = Vec::new();
    let mut rest = sql;
    while let Some(start) = rest.find([SOURCE, REFERENCE, IDENTIFIER]) {
        pieces.push(Piece::Text(&rest[..start]));
        let (marker, after) = rest[start..].split_at(1);
        let (held, tail) = after.split_once(CLOSE).unwrap_or_else(|| unreachable!());
        pieces.push(match marker.chars().next() {
            Some(SOURCE) => Piece::Source(held),
            Some(REFERENCE) => Piece::Reference(held),
            _ => {
                let identifier = held
                    .parse()
                    .ok()
                    .and_then(|index: usize| identifiers.get(index));
                Piece::Text(identifier.unwrap_or_else(|| unreachable!()))
            }
        });
        rest = tail;
    }
    pieces.push(Piece::Text(rest));
    let order: Vec<&str> = pieces
        .iter()
        .filter_map(|piece| match piece {
            Piece::Source(alias) => Some(*alias),
            Piece::Text(_) | Piece::Reference(_) => None,
        })
        .collect();
    let mut numbered = String::with_capacity(sql.len());
    for piece in pieces {
        match piece {
            Piece::Text(text) => numbered.push_str(text),
            Piece::Source(alias) | Piece::Reference(alias) => {
                let number = order.iter().position(|source| *source == alias);
                let _ = write!(numbered, "t{}", number.unwrap_or_else(|| unreachable!()));
            }
        }
    }
    numbered
}

/// A row a statement reads: the alias of its table source, and its entity.
#[derive(Clone, Copy)]
struct Row<'m> {
    alias: Alias,
    entity: EntityMetadata<'m>,
}

/// The rows one lexical scope's operations read: its own, and those its
/// joins reach.
struct ScopeRows<'m> {
    row: Row<'m>,
    joins: Vec<Row<'m>>,
}

impl<'m> ScopeRows<'m> {
    fn reached(&self, from: Option<usize>) -> Row<'m> {
        from.map_or(self.row, |join| self.joins[join])
    }
}

/// What a read's text is written from: the model, its binding, the aliases
/// handed out so far, and the binding's identifiers the text names.
struct Text<'t> {
    model: &'t DomainModel,
    binding: &'t ResolvedBinding,
    aliases: Cell<usize>,
    identifiers: RefCell<Vec<Cow<'t, str>>>,
}

impl<'t> Text<'t> {
    fn row(&self, entity: EntityMetadata<'t>) -> Row<'t> {
        let alias = self.aliases.get();
        self.aliases.set(alias + 1);
        Row {
            alias: Alias(alias),
            entity,
        }
    }

    fn target(&self, hop: Direction) -> Row<'t> {
        self.row(self.model.entity_by_id(hop.target()))
    }

    fn identifier(&self, identifier: Cow<'t, str>) -> Identifier {
        let mut identifiers = self.identifiers.borrow_mut();
        identifiers.push(identifier);
        Identifier(identifiers.len() - 1)
    }

    /// The table source introducing `row`.
    fn source(&self, row: Row<'_>) -> String {
        let table = self
            .binding
            .table(row.entity)
            .map_or("", |table| table.sql_reference());
        let table = self.identifier(Cow::Borrowed(table));
        format!("{table} {SOURCE}{}{CLOSE}", row.alias.0)
    }

    fn slot(&self, row: Row<'t>, slot: SlotPosition) -> String {
        let columns = row
            .entity
            .layout()
            .map_or(&[][..], |layout| layout.columns());
        let column = self.binding.dialect().quote(columns[slot.index()].column());
        format!("{}.{}", row.alias, self.identifier(column))
    }

    fn column(&self, row: Row<'t>, member: MemberPosition) -> String {
        row.entity
            .layout()
            .and_then(|layout| layout.slot_of(member))
            .map_or_else(String::new, |slot| self.slot(row, slot))
    }

    /// The seek admitting the rows `order` places after a coordinate whose
    /// carriers are null where `nulls` says, as `m-sql` expands it: a range
    /// over a non-null leading carrier, then one branch per term, tying
    /// with every term before it and passing its own, each measured against
    /// where the emitted ordering placed nulls. A branch admitting nothing
    /// is left out, and a seek left with none admits no row. Each carrier
    /// it compares is pushed onto `binds` in text order.
    fn seek(
        &self,
        row: Row<'t>,
        order: &[OrderTerm],
        nulls: &[bool],
        binds: &mut Vec<RootBind>,
    ) -> String {
        let dialect = self.binding.dialect();
        let column = |term: &OrderTerm| self.column(row, term.member);
        let strict = |term: &OrderTerm, ranged: bool| match (term.direction, ranged) {
            (SortDirection::Ascending, false) => ">",
            (SortDirection::Ascending, true) => ">=",
            (SortDirection::Descending, false) => "<",
            (SortDirection::Descending, true) => "<=",
        };
        let mut parts = Vec::with_capacity(2);
        if !nulls[0] {
            parts.push(format!(
                "{} {} ?",
                column(&order[0]),
                strict(&order[0], true)
            ));
            binds.push(RootBind::Carrier(0));
        }
        let mut branches = Vec::with_capacity(order.len());
        let mut loose = false;
        for (depth, term) in order.iter().enumerate() {
            let last = nulls_last(row.entity, term, dialect);
            if nulls[depth] && last {
                continue;
            }
            let mut conjuncts = Vec::with_capacity(depth + 1);
            for (at, tied) in order[..depth].iter().enumerate() {
                if nulls[at] {
                    conjuncts.push(format!("{} is null", column(tied)));
                } else {
                    conjuncts.push(format!("{} = ?", column(tied)));
                    binds.push(RootBind::Carrier(at));
                }
            }
            let spans = !nulls[depth] && last;
            let after = if nulls[depth] {
                format!("{} is not null", column(term))
            } else {
                binds.push(RootBind::Carrier(depth));
                let passed = format!("{} {} ?", column(term), strict(term, false));
                if spans {
                    format!("{passed} or {} is null", column(term))
                } else {
                    passed
                }
            };
            if depth == 0 {
                loose = spans;
                branches.push(after);
            } else {
                conjuncts.push(if spans { format!("({after})") } else { after });
                branches.push(format!("({})", conjuncts.join(" and ")));
            }
        }
        if branches.is_empty() {
            return "1 = 0".to_owned();
        }
        let disjunction = branches.join(" or ");
        parts.push(if branches.len() > 1 || loose {
            format!("({disjunction})")
        } else {
            disjunction
        });
        parts.join(" and ")
    }

    /// The correlation of the row `hop` reaches, `target`, with the row it
    /// starts from.
    fn correlation(&self, hop: Direction, target: Row<'t>, from: Row<'t>) -> String {
        format!(
            "{} = {}",
            self.column(target, hop.target_member()),
            self.column(from, hop.source())
        )
    }

    /// The `left join`s of `selection` from its scope's row `row`, and the
    /// rows of the scope.
    fn joins(&self, selection: &Selection, row: Row<'t>) -> (String, ScopeRows<'t>) {
        let mut rows = ScopeRows {
            row,
            joins: Vec::with_capacity(selection.joins.len()),
        };
        let text = selection
            .joins
            .iter()
            .fold(String::new(), |mut text, join| {
                let from = rows.reached(join.from);
                let target = self.target(join.hop);
                rows.joins.push(target);
                let _ = write!(
                    text,
                    " left join {} on {}",
                    self.source(target),
                    self.correlation(join.hop, target, from)
                );
                text
            });
        (text, rows)
    }

    /// The `on` terms of the join `join` and every join it continues from,
    /// in join order.
    fn joined_through(&self, scoped: &Scoped<'_, 't>, join: usize) -> String {
        let mut chain = Vec::new();
        let mut next = Some(join);
        while let Some(index) = next {
            let join = scoped.selection.joins[index];
            chain.push(self.correlation(
                join.hop,
                scoped.rows.joins[index],
                scoped.rows.reached(join.from),
            ));
            next = join.from;
        }
        chain.reverse();
        chain.join(" and ")
    }

    /// `shape` as one term of a junction, where a constant reads as a
    /// comparison that is always or never true.
    fn term(&self, shape: &PredicateShape, rows: &Scoped<'_, 't>) -> String {
        match shape {
            PredicateShape::Constant(true) => "1 = 1".to_owned(),
            PredicateShape::Constant(false) => "1 = 0".to_owned(),
            PredicateShape::Compare(operator, field) => {
                format!("{} {} ?", self.subject(field, rows), comparator(*operator))
            }
            PredicateShape::Between(field) => {
                format!("{} between ? and ?", self.subject(field, rows))
            }
            PredicateShape::NullCheck { field, is_null } => {
                let check = format!("{} is null", self.subject(field, rows));
                if *is_null {
                    check
                } else {
                    format!("not {check}")
                }
            }
            PredicateShape::Match {
                field,
                negated,
                case_insensitive,
                escaped,
            } => {
                let subject = self.subject(field, rows);
                let (subject, pattern) = if *case_insensitive {
                    (format!("lower({subject})"), "lower(?)")
                } else {
                    (subject, "?")
                };
                let operator = if *negated { "not like" } else { "like" };
                let escape = if *escaped { " escape ?" } else { "" };
                format!("{subject} {operator} {pattern}{escape}")
            }
            PredicateShape::Membership { field, negated } => {
                let neutral_type = self
                    .reached(field, rows)
                    .member(field.member)
                    .neutral_type();
                let membership = format!(
                    "{} = any({})",
                    self.subject(field, rows),
                    self.binding.dialect().array_parameter(neutral_type)
                );
                if *negated {
                    format!("not {membership}")
                } else {
                    membership
                }
            }
            PredicateShape::And(operands) => operands
                .iter()
                .map(|operand| self.term(operand, rows))
                .collect::<Vec<_>>()
                .join(" and "),
            PredicateShape::Or(operands) => operands
                .iter()
                .map(|operand| self.term(operand, rows))
                .collect::<Vec<_>>()
                .join(" or "),
            PredicateShape::Not(operand) => format!("not {}", self.whole(operand, rows)),
            PredicateShape::Group(operand) => format!("({})", self.term(operand, rows)),
            PredicateShape::Quantified {
                quantifier,
                reach,
                hop,
                condition,
            } => self.quantified(*quantifier, reach, *hop, condition.as_deref(), rows),
            PredicateShape::Presence {
                reach,
                hop,
                condition,
                negated,
                joined,
            } => {
                if let Some(join) = joined {
                    return self.joined_presence(
                        rows.rows.joins[*join],
                        condition.as_deref(),
                        *negated,
                    );
                }
                let present = |row: Row<'t>| self.exists(*hop, row, condition.as_deref(), false);
                let present = self.reaching(reach, rows, &present, Some("false"));
                if *negated {
                    format!("not {present}")
                } else {
                    present
                }
            }
        }
    }

    /// A quantifier: `any` asks for a related row making its condition
    /// true, `none` for none, and `all` for none leaving it false or
    /// unknown. Through a hop reaching no row, no related row exists.
    fn quantified(
        &self,
        quantifier: Quantifier,
        reach: &Reach,
        hop: Direction,
        condition: Option<&Selection>,
        rows: &Scoped<'_, 't>,
    ) -> String {
        let quantify = |row: Row<'t>| {
            let exists = self.exists(hop, row, condition, quantifier == Quantifier::All);
            if quantifier == Quantifier::Any {
                exists
            } else {
                format!("not {exists}")
            }
        };
        let empty = if quantifier == Quantifier::Any {
            "false"
        } else {
            "true"
        };
        self.reaching(reach, rows, &quantify, Some(empty))
    }

    /// `shape` as one term that no neighbouring operator re-associates: a
    /// junction in parentheses.
    fn whole(&self, shape: &PredicateShape, rows: &Scoped<'_, 't>) -> String {
        match shape {
            PredicateShape::And(_) | PredicateShape::Or(_) => {
                format!("({})", self.term(shape, rows))
            }
            shape => self.term(shape, rows),
        }
    }

    /// `shape` conjoined beside another term: a disjunction in parentheses,
    /// so the conjunction cannot re-associate into its last branch.
    fn conjunct(&self, shape: &PredicateShape, rows: &Scoped<'_, 't>) -> String {
        match shape {
            PredicateShape::Or(_) => format!("({})", self.term(shape, rows)),
            shape => self.term(shape, rows),
        }
    }

    fn reached(&self, field: &Field, rows: &Scoped<'_, 't>) -> EntityMetadata<'t> {
        match &field.reach {
            Reach::Row => rows.rows.row.entity,
            Reach::Joined(join) => rows.rows.joins[*join].entity,
            Reach::Hops { hops, .. } => self.model.entity_by_id(
                hops.last()
                    .map_or_else(|| unreachable!(), |hop| hop.target()),
            ),
        }
    }

    /// The value an operation compares: its member of the row it reaches.
    fn subject(&self, field: &Field, rows: &Scoped<'_, 't>) -> String {
        self.reaching(
            &field.reach,
            rows,
            &|row| self.column(row, field.member),
            None,
        )
    }

    /// What `at` answers at the row `reach` reaches. Through hops each is a
    /// correlated scalar subquery selecting the next, so it asserts its own
    /// cardinality where it is evaluated, and a Boolean answer takes
    /// `absent` where a hop reaches no row.
    fn reaching(
        &self,
        reach: &Reach,
        rows: &Scoped<'_, 't>,
        at: &dyn Fn(Row<'t>) -> String,
        absent: Option<&str>,
    ) -> String {
        match reach {
            Reach::Row => at(rows.rows.row),
            Reach::Joined(join) => at(rows.rows.joins[*join]),
            Reach::Hops { from, hops } => {
                let confined = from.map(|join| self.joined_through(rows, join));
                self.scalar(rows.rows.reached(*from), hops, confined, at, absent)
            }
        }
    }

    /// The correlated scalar subquery of the first of `hops` from `from`,
    /// selecting what the rest answer at the row the last reaches. A
    /// subquery confined to a join repeats the join's terms after its own.
    fn scalar(
        &self,
        from: Row<'t>,
        hops: &[Direction],
        confined: Option<String>,
        at: &dyn Fn(Row<'t>) -> String,
        absent: Option<&str>,
    ) -> String {
        let (hop, rest) = hops.split_first().unwrap_or_else(|| unreachable!());
        let target = self.target(*hop);
        let value = if rest.is_empty() {
            at(target)
        } else {
            self.scalar(target, rest, None, at, absent)
        };
        let correlation = self.correlation(*hop, target, from);
        let terms = confined.map_or(correlation.clone(), |confined| {
            format!("{correlation} and {confined}")
        });
        let subquery = format!(
            "(select {value} from {} where {terms})",
            self.source(target)
        );
        absent.map_or(subquery.clone(), |absent| {
            format!("coalesce({subquery}, {absent})")
        })
    }

    /// A correlated `exists` of a related row of `hop` from `from` making
    /// `condition` true, or, `counterexample`, not true.
    fn exists(
        &self,
        hop: Direction,
        from: Row<'t>,
        condition: Option<&Selection>,
        counterexample: bool,
    ) -> String {
        let target = self.target(hop);
        let correlation = self.correlation(hop, target, from);
        let (joins, interior) = condition.map_or((String::new(), None), |condition| {
            let (joins, rows) = self.joins(condition, target);
            let scoped = Scoped {
                rows: &rows,
                selection: condition,
            };
            let interior = if counterexample {
                format!("not ({}) is true", self.term(&condition.condition, &scoped))
            } else {
                self.conjunct(&condition.condition, &scoped)
            };
            (joins, Some(interior))
        });
        let terms = interior.map_or(correlation.clone(), |interior| {
            format!("{correlation} and {interior}")
        });
        format!(
            "exists (select 1 from {}{joins} where {terms})",
            self.source(target)
        )
    }

    /// Presence, or a match, read from its target's joined row: the target
    /// is there exactly where its first key column, which no row holds null,
    /// is not null, and a match is tested for truth beneath that presence.
    fn joined_presence(
        &self,
        target: Row<'t>,
        condition: Option<&Selection>,
        negated: bool,
    ) -> String {
        let key = target.entity.key_members().next();
        let key = key.unwrap_or_else(|| unreachable!());
        let absent = format!("{} is null", self.column(target, key));
        let Some(condition) = condition else {
            return if negated {
                absent
            } else {
                format!("not {absent}")
            };
        };
        let rows = ScopeRows {
            row: target,
            joins: Vec::new(),
        };
        let scoped = Scoped {
            rows: &rows,
            selection: condition,
        };
        let present = format!(
            "case when {absent} then false else ({}) is true end",
            self.term(&condition.condition, &scoped)
        );
        if negated {
            format!("not {present}")
        } else {
            present
        }
    }
}

/// A scope's rows beside the selection whose joins reach them.
struct Scoped<'r, 'm> {
    rows: &'r ScopeRows<'m>,
    selection: &'r Selection,
}

fn comparator(operator: Comparison) -> &'static str {
    match operator {
        Comparison::Eq => "=",
        Comparison::NotEq => "<>",
        Comparison::GreaterThan => ">",
        Comparison::GreaterThanEquals => ">=",
        Comparison::LessThan => "<",
        Comparison::LessThanEquals => "<=",
    }
}

/// The kind of write a statement makes, the members it writes, and the rows
/// it opens or addresses.
#[derive(Clone, Copy)]
enum Write<'s> {
    Insert(&'s [MemberPosition], Rows),
    Update(&'s [MemberPosition], Address),
    Delete(Address),
}

/// Columns a write names, unqualified and in table order, each with the
/// member it stores.
struct Columns<'c>(Vec<(Cow<'c, str>, MemberPosition)>);

impl Columns<'_> {
    fn names(&self) -> String {
        self.0
            .iter()
            .map(|(column, _)| column.as_ref())
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// An array parameter for each column, cast to its member's type.
    fn arrays(&self, entity: EntityMetadata<'_>, dialect: &Dialect) -> String {
        self.0
            .iter()
            .map(|(_, member)| dialect.array_parameter(entity.member(*member).neutral_type()))
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// Each column compared with, or assigned, one parameter.
    fn pairs(&self, separator: &str) -> String {
        self.0
            .iter()
            .map(|(column, _)| format!("{column} = ?"))
            .collect::<Vec<_>>()
            .join(separator)
    }

    fn bound(&self, bound: fn(MemberPosition) -> Bound) -> impl Iterator<Item = Bound> + '_ {
        self.0.iter().map(move |(_, member)| bound(*member))
    }
}

/// A write names its columns unqualified, in table order: an insert's
/// present columns, an update's assigned ones, and the key columns that
/// address rows, followed by a gated write's version column.
fn render_write(
    write: Write<'_>,
    entity: EntityMetadata<'_>,
    binding: &ResolvedBinding,
) -> StatementTemplate {
    let dialect = binding.dialect();
    let slots = entity.layout().map_or(&[][..], |layout| layout.columns());
    let columns = |written: &dyn Fn(MemberPosition) -> bool| {
        Columns(
            slots
                .iter()
                .filter_map(|slot| match *slot.contributor() {
                    SlotContributor::Attribute(member) if written(member) => {
                        Some((dialect.quote(slot.column()), member))
                    }
                    _ => None,
                })
                .collect(),
        )
    };
    let keys = columns(&|member| entity.member(member).is_primary_key());
    let address = |address: Address| -> (String, Vec<Bound>) {
        match address {
            Address::Key { gate } => {
                let gate = gate.map_or(Columns(Vec::new()), |version| {
                    columns(&|member| member == version)
                });
                let compared = Columns(keys.0.iter().chain(&gate.0).cloned().collect());
                (
                    compared.pairs(" and "),
                    keys.bound(Bound::Member)
                        .chain(gate.bound(|_| Bound::Gate))
                        .collect(),
                )
            }
            Address::Keys => (
                format!("{} = any({})", keys.names(), keys.arrays(entity, dialect)),
                keys.bound(Bound::Each).collect(),
            ),
        }
    };
    let table = binding
        .table(entity)
        .map_or("", |table| table.sql_reference());
    let (sql, bound) = match write {
        Write::Insert(present, rows) => {
            let written = columns(&|member| present.contains(&member));
            let (source, bound) = match rows {
                Rows::One => (
                    format!("values ({})", vec!["?"; written.0.len()].join(", ")),
                    written.bound(Bound::Member).collect(),
                ),
                Rows::Many => (
                    format!("select * from unnest({})", written.arrays(entity, dialect)),
                    written.bound(Bound::Each).collect(),
                ),
            };
            (
                format!("insert into {table}({}) {source}", written.names()),
                bound,
            )
        }
        Write::Update(assigned, target) => {
            let written = columns(&|member| assigned.contains(&member));
            let (addressed, by) = address(target);
            (
                format!(
                    "update {table} set {} where {addressed}",
                    written.pairs(", ")
                ),
                written.bound(Bound::Member).chain(by).collect(),
            )
        }
        Write::Delete(target) => {
            let (addressed, by) = address(target);
            (format!("delete from {table} where {addressed}"), by)
        }
    };
    StatementTemplate {
        sql: sql.into(),
        member_cells: Box::default(),
        coordinate_cells: Box::default(),
        bound: bound.into(),
        read_binds: Box::default(),
    }
}

/// The `order by` term sorting `column` as `term` says. It states a Null
/// Placement only for a `nullable` member, and only where the dialect's own
/// placement differs.
fn ordering(column: &str, term: &OrderTerm, nullable: bool, dialect: &Dialect) -> String {
    let direction = match term.direction {
        SortDirection::Ascending => "asc",
        SortDirection::Descending => "desc",
    };
    let placement = match (nullable, dialect.null_order(), term.direction, term.nulls) {
        (true, NullOrder::Largest, SortDirection::Ascending, NullPlacement::NullsFirst) => {
            " nulls first"
        }
        (true, NullOrder::Largest, SortDirection::Descending, NullPlacement::NullsLast) => {
            " nulls last"
        }
        (false, ..)
        | (true, NullOrder::Largest, SortDirection::Ascending, NullPlacement::NullsLast)
        | (true, NullOrder::Largest, SortDirection::Descending, NullPlacement::NullsFirst) => "",
    };
    format!("{column} {direction}{placement}")
}

#[cfg(test)]
mod tests;
