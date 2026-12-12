//! The read renderer: a read's select, its stream-page seek arms, and the
//! locking select that joins unlocked candidates back to their table.

use std::borrow::Cow;
use std::collections::HashSet;
use std::fmt::Write as _;

use super::text::{Scoped, Text, nulls_last, numbered, ordering};
use super::{ReadLock, StatementTemplate, Window};
use crate::database_binding::ResolvedBinding;
use crate::model::{DomainModel, EntityMetadata, MemberPosition};
use crate::object_query::MemberSortKey;
use crate::predicate::{JoinedPredicate, PredicateShape};
use crate::read_planning::RootBind;
use crate::storage_layout::{ColumnSlot, SlotPosition};

/// What a read's statement says past its select list.
#[derive(Clone, Copy)]
pub(super) struct Clauses<'s> {
    pub(super) predicate: &'s JoinedPredicate,
    pub(super) sort_keys: &'s [MemberSortKey],
    pub(super) window: &'s Window,
    pub(super) lock: ReadLock,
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

/// What a read's own select projects.
#[derive(Clone, Copy)]
enum Projection<'s> {
    /// Every column of the entity's layout in table order, then each
    /// coordinate these aliases name.
    Rows(&'s [String]),
    /// The key columns alone, in key order: the identities of the rows a
    /// locking select joins back to.
    Keys,
}

/// A read selects every column of the entity's layout, in table order, and
/// adds its clauses in their fixed order: the joins its condition shares,
/// `where`, `order by`, `limit`, `offset` and the lock. A stream page also
/// selects the coordinate of each Continuation Order term, and a page after
/// the first conjoins its seek with the query's condition. Where that seek
/// starts at a non-null leading carrier whose nulls the ordering places
/// last, its range leaves them out, so a second arm reads them and the two
/// arms are ordered and capped as one.
///
/// A database locks every row a locking select scans, and accepts no lock
/// on a union's arms, so a locking read with an offset, or with two arms,
/// selects its rows unlocked and locks them in an outer select that joins
/// them back to the table.
pub(super) fn render_read<'m>(
    model: &'m DomainModel,
    entity: EntityMetadata<'m>,
    clauses: Clauses<'_>,
    binding: &'m ResolvedBinding,
) -> StatementTemplate {
    let layout = entity.layout();
    let columns = layout.map_or(&[][..], |layout| layout.columns());
    let captures = match clauses.window {
        Window::Stream { .. } => capture_aliases(model, clauses.sort_keys.len()),
        Window::Whole | Window::Limit | Window::LimitOffset => Vec::new(),
    };
    let unlocked = Clauses {
        lock: ReadLock::None,
        ..clauses
    };
    let arm = |clauses, projection, continued| {
        render_arm(model, entity, clauses, binding, (projection, continued))
    };
    let rows = Projection::Rows(&captures);
    let (sql, read_binds) = match (clauses.window, clauses.lock) {
        (Window::Stream { seek: Some(nulls) }, lock)
            if !nulls[0] && nulls_last(entity, &clauses.sort_keys[0], binding.dialect()) =>
        {
            let (ordinary, mut binds) = arm(unlocked, rows, Continued::After(nulls));
            let (tail, tail_binds) = arm(unlocked, rows, Continued::NullTail);
            binds.extend(tail_binds);
            binds.push(RootBind::Rows);
            let union = format!("(({ordinary}) union all ({tail}))");
            let sql = match lock {
                ReadLock::None => {
                    let dialect = binding.dialect();
                    let cells = columns
                        .iter()
                        .map(|slot| dialect.quote(slot.column()).into_owned())
                        .chain(captures.iter().cloned())
                        .map(|cell| format!("u.{cell}"))
                        .collect::<Vec<_>>()
                        .join(", ");
                    let order = clauses
                        .sort_keys
                        .iter()
                        .zip(&captures)
                        .map(|(term, alias)| {
                            let nullable = entity.member(term.member).nullable();
                            ordering(&format!("u.{alias}"), term, nullable, dialect)
                        })
                        .collect::<Vec<_>>()
                        .join(", ");
                    format!("select {cells} from {union} u order by {order} limit ?")
                }
                ReadLock::Shared => {
                    let candidates = Candidates {
                        relation: union,
                        alias: "u",
                        capped: true,
                    };
                    render_locked(
                        model,
                        entity,
                        clauses.sort_keys,
                        binding,
                        (candidates, &captures),
                    )
                }
            };
            (sql, binds)
        }
        (Window::Stream { seek: Some(nulls) }, _) => arm(clauses, rows, Continued::After(nulls)),
        (Window::LimitOffset, ReadLock::Shared) => {
            let (window, binds) = arm(unlocked, Projection::Keys, Continued::Start);
            let candidates = Candidates {
                relation: format!("({window})"),
                alias: "p",
                capped: false,
            };
            let sql = render_locked(model, entity, clauses.sort_keys, binding, (candidates, &[]));
            (sql, binds)
        }
        _ => arm(clauses, rows, Continued::Start),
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

/// The unlocked relation, already rendered, selecting the rows a locking
/// select joins back to, and whether that select caps them again.
struct Candidates {
    relation: String,
    alias: &'static str,
    capped: bool,
}

/// The locking select over `candidates`: it joins them back to the entity's
/// table on the whole key, projects the table's rows as `render_arm` does,
/// orders them by `order`, caps them where `candidates` says, and takes the
/// shared lock on the table's rows alone. It binds nothing of its own, and
/// restarts the alias sequence, as `candidates` did.
fn render_locked<'m>(
    model: &'m DomainModel,
    entity: EntityMetadata<'m>,
    order: &[MemberSortKey],
    binding: &'m ResolvedBinding,
    (candidates, captures): (Candidates, &[String]),
) -> String {
    let text = Text::new(model, binding);
    let root = text.row(entity);
    let Candidates {
        relation,
        alias,
        capped,
    } = candidates;
    let relation = text.verbatim(Cow::Owned(relation));
    let mut sql = format!(
        "select {} from {relation} {alias} join {} on {}{}",
        text.cells(root, order, captures),
        text.source(root),
        text.key_join(root, alias),
        text.order_by(root, order),
    );
    if capped {
        sql.push_str(" limit ?");
    }
    let _ = write!(sql, " for share of {}", root.alias);
    numbered(&sql, &text.verbatim.borrow())
}

/// One `select` of a read, which projects what `projection` says, and what
/// each run of its placeholders binds.
fn render_arm<'m>(
    model: &'m DomainModel,
    entity: EntityMetadata<'m>,
    clauses: Clauses<'_>,
    binding: &'m ResolvedBinding,
    (projection, continued): (Projection<'_>, Continued<'_>),
) -> (String, Vec<RootBind>) {
    let text = Text::new(model, binding);
    let root = text.row(entity);
    let (joins, rows) = text.joins(clauses.predicate, root);
    let cells = match projection {
        Projection::Rows(captures) => text.cells(root, clauses.sort_keys, captures),
        Projection::Keys => entity
            .key_members()
            .map(|member| text.column(root, member))
            .collect::<Vec<_>>()
            .join(", "),
    };
    let mut sql = format!("select {cells} from {}{joins}", text.source(root));
    let mut binds = vec![RootBind::Operands];
    let seek = match continued {
        Continued::Start => None,
        Continued::After(nulls) => Some(text.seek(root, clauses.sort_keys, nulls, &mut binds)),
        Continued::NullTail => Some(format!(
            "{} is null",
            text.column(root, clauses.sort_keys[0].member)
        )),
    };
    let condition = (clauses.predicate.predicate != PredicateShape::Constant(true)).then(|| {
        let scoped = Scoped {
            rows: &rows,
            joined: clauses.predicate,
        };
        let condition = text.term(&clauses.predicate.predicate, &scoped);
        if seek.is_some() && disjunctive(&clauses.predicate.predicate) {
            format!("({condition})")
        } else {
            condition
        }
    });
    let conditions: Vec<String> = condition.into_iter().chain(seek).collect();
    if !conditions.is_empty() {
        let _ = write!(sql, " where {}", conditions.join(" and "));
    }
    sql.push_str(&text.order_by(root, clauses.sort_keys));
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
    (numbered(&sql, &text.verbatim.borrow()), binds)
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

/// Whether `shape` renders with an `or` outside any parentheses, which an
/// `and` beside it would re-associate.
fn disjunctive(shape: &PredicateShape) -> bool {
    match shape {
        PredicateShape::Or(_) => true,
        PredicateShape::And(operands) => operands.iter().any(disjunctive),
        _ => false,
    }
}
