//! The read renderer: a read's select list, its stream-page seek branches,
//! and the locking select that joins an unlocked candidate relation back to
//! its table.

use std::borrow::Cow;
use std::collections::HashSet;
use std::fmt::Write as _;

use super::text::{
    FamilyTags, Row, Scoped, Text, family_tags, key_columns, key_join, nulls_last, ordering,
};
use super::{Placeholder, ReadInput, ReadLock, StatementTemplate, VariantCell, Window};
use crate::database_binding::ResolvedBinding;
use crate::dialect::Dialect;
use crate::model::{DomainModel, EntityMetadata, MemberPosition};
use crate::object_query::MemberSortKey;
use crate::predicate::{JoinedPredicate, PredicateShape};
use crate::storage_layout::{Column, ConcreteSelectionMapping, MappedConcrete};

/// What a read's statement says past its select list.
#[derive(Clone, Copy)]
pub(super) struct Clauses<'s> {
    pub(super) predicate: &'s JoinedPredicate,
    pub(super) parent_keys: Option<MemberPosition>,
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

/// The prefix of the result alias each captured sort-key value takes.
const CAPTURE: &str = "parallax_seek_";

/// What a read projects: the cells of its concrete selection's mapping,
/// then the sort-key values a stream page captures, each under its alias.
/// Every projected list of a read and every result cell its template names
/// come from here, and the family's tags name the concrete of each row its
/// tag cell holds.
struct SelectList<'a, 'm> {
    mapping: &'a ConcreteSelectionMapping<'m>,
    capture_aliases: &'a [String],
    tags: Option<&'a FamilyTags<'m>>,
}

impl<'m> SelectList<'_, 'm> {
    /// The columns each result cell takes from the one table read.
    fn cell_columns(&self) -> impl Iterator<Item = &'m Column> + '_ {
        let table = &self.mapping.tables()[0];
        table
            .cell_columns
            .iter()
            .map(|&position| table.table.column(position))
    }

    /// One branch's cells over `row`: each column qualified by its alias,
    /// then the column of each captured sort key under its alias.
    fn branch(&self, text: &Text<'m>, row: Row<'m>, order: &[MemberSortKey]) -> String {
        self.cell_columns()
            .map(|column| text.qualified(row, column))
            .chain(
                order
                    .iter()
                    .zip(self.capture_aliases)
                    .map(|(term, alias)| format!("{} {alias}", text.column(row, term.member))),
            )
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// The same cells read through the enclosing select `alias` names.
    fn through(&self, alias: &str, dialect: &Dialect) -> String {
        self.cell_columns()
            .map(|column| dialect.quote(column.name()).into_owned())
            .chain(self.capture_aliases.iter().cloned())
            .map(|cell| format!("{alias}.{cell}"))
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// The cells a candidate relation projects over `row`: the identity
    /// cells alone, its key columns.
    fn identity(text: &Text<'m>, row: Row<'m>) -> String {
        key_columns(row.entity)
            .map(|column| text.qualified(row, column))
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// The match of `row` to the candidate relation `candidates` names on
    /// every identity cell, which the relation projects under its column's
    /// own name.
    fn join_back(text: &Text<'m>, row: Row<'m>, candidates: &str) -> String {
        key_join(row.entity, text.dialect(), |_, column| {
            let column = text.verbatim(column);
            format!("{candidates}.{column} = {}.{column}", row.alias)
        })
    }

    /// Each concrete with its members' cells, each capture's cell, in term
    /// order, and the cell naming each row's concrete by its tag, where the
    /// read projects one.
    fn template_cells(&self) -> (Box<[MappedConcrete]>, Box<[usize]>, Option<VariantCell>) {
        let cells = self.mapping.cells();
        let variant_cell = self
            .mapping
            .tag_cell()
            .zip(self.tags)
            .map(|(cell, tags)| VariantCell {
                cell,
                names: tags.tags.iter().map(|&tag| tag.clone()).collect(),
            });
        (
            self.mapping.concretes().into(),
            (cells..cells + self.capture_aliases.len()).collect(),
            variant_cell,
        )
    }
}

/// A read selects its select list's cells and adds its clauses in their
/// fixed order: the joins its condition shares, `where`, `order by`,
/// `limit`, `offset` and the lock. A stream page also selects the sort-key
/// value of each Continuation Order term, and a page after the first
/// conjoins its seek with the query's condition. Where that seek starts at
/// a non-null leading carrier whose nulls the ordering places last, its
/// range leaves them out, so a second branch reads them and the two
/// branches are ordered and capped as one.
///
/// A database locks every row a locking select scans, and accepts no lock
/// on a union's branches, so a locking read with an offset, or with two
/// branches, selects its rows unlocked and locks them in an outer select
/// that joins them back to the table.
pub(super) fn render_read<'m>(
    model: &'m DomainModel,
    entity: EntityMetadata<'m>,
    clauses: Clauses<'_>,
    binding: &'m ResolvedBinding,
) -> StatementTemplate {
    let mapping = ConcreteSelectionMapping::of(entity);
    let captures = match clauses.window {
        Window::Stream { .. } => capture_aliases(model, clauses.sort_keys.len()),
        Window::Whole | Window::Limit | Window::LimitOffset => Vec::new(),
    };
    let tags = family_tags(entity);
    let select = SelectList {
        mapping: &mapping,
        capture_aliases: &captures,
        tags: tags.as_ref(),
    };
    let unlocked = Clauses {
        lock: ReadLock::None,
        ..clauses
    };
    let branch = |clauses, projection, continued| {
        render_branch(model, entity, clauses, binding, (projection, continued))
    };
    let rows = Projection::Rows(&select);
    let (sql, placeholders) = match (clauses.window, clauses.lock) {
        (Window::Stream { seek: Some(nulls) }, lock)
            if !nulls[0] && nulls_last(entity, &clauses.sort_keys[0], binding.dialect()) =>
        {
            let (ordinary, mut placeholders) = branch(unlocked, rows, Continued::After(nulls));
            let (tail, tail_placeholders) = branch(unlocked, rows, Continued::NullTail);
            placeholders.extend(tail_placeholders);
            placeholders.push(Placeholder::Scalar(ReadInput::RowCount));
            let union = format!("(({ordinary}) union all ({tail}))");
            let sql = match lock {
                ReadLock::None => {
                    let dialect = binding.dialect();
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
                    format!(
                        "select {} from {union} u order by {order} limit ?",
                        select.through("u", dialect)
                    )
                }
                ReadLock::Shared => {
                    let candidates = CandidateRelation {
                        relation: union,
                        alias: "u",
                        capped: true,
                    };
                    render_join_back(
                        model,
                        entity,
                        clauses.sort_keys,
                        binding,
                        (candidates, &select),
                    )
                }
            };
            (sql, placeholders)
        }
        (Window::Stream { seek: Some(nulls) }, _) => branch(clauses, rows, Continued::After(nulls)),
        (Window::LimitOffset, ReadLock::Shared) => {
            let (window, placeholders) = branch(unlocked, Projection::Identity, Continued::Start);
            let candidates = CandidateRelation {
                relation: format!("({window})"),
                alias: "p",
                capped: false,
            };
            let sql = render_join_back(
                model,
                entity,
                clauses.sort_keys,
                binding,
                (candidates, &select),
            );
            (sql, placeholders)
        }
        _ => branch(clauses, rows, Continued::Start),
    };
    let (concretes, capture_cells, variant_cell) = select.template_cells();
    StatementTemplate {
        sql: sql.into(),
        concretes,
        variant_cell,
        capture_cells,
        read_placeholders: placeholders.into(),
        write_placeholders: Box::default(),
    }
}

/// What a branch's select projects.
#[derive(Clone, Copy)]
enum Projection<'s, 'a, 'm> {
    /// The select list's cells.
    Rows(&'s SelectList<'a, 'm>),
    /// The identity cells alone: a candidate relation's.
    Identity,
}

/// The unlocked relation, already rendered, selecting the rows a locking
/// select joins back to, and whether that select caps them again.
struct CandidateRelation {
    relation: String,
    alias: &'static str,
    capped: bool,
}

/// The locking select over `candidates`: it joins them back to the entity's
/// table on the identity cells, projects the table's rows as a branch does,
/// orders them by `order`, caps them where `candidates` says, and takes the
/// shared lock on the table's rows alone. It binds nothing of its own, and
/// restarts the alias sequence, as `candidates` did.
fn render_join_back<'m>(
    model: &'m DomainModel,
    entity: EntityMetadata<'m>,
    order: &[MemberSortKey],
    binding: &'m ResolvedBinding,
    (candidates, select): (CandidateRelation, &SelectList<'_, 'm>),
) -> String {
    let text = Text::new(model, binding);
    let root = text.row(entity);
    let CandidateRelation {
        relation,
        alias,
        capped,
    } = candidates;
    let relation = text.verbatim(Cow::Owned(relation));
    let mut sql = format!(
        "select {} from {relation} {alias} join {} on {}{}",
        select.branch(&text, root, order),
        text.source(root),
        SelectList::join_back(&text, root, alias),
        text.order_by(root, order),
    );
    if capped {
        sql.push_str(" limit ?");
    }
    let _ = write!(sql, " {}", binding.dialect().shared_lock_clause(root.alias));
    text.finish(&sql).0
}

/// One `select` of a read, which projects what `projection` says, and the
/// placeholder of each `?` it writes.
fn render_branch<'m>(
    model: &'m DomainModel,
    entity: EntityMetadata<'m>,
    clauses: Clauses<'_>,
    binding: &'m ResolvedBinding,
    (projection, continued): (Projection<'_, '_, 'm>, Continued<'_>),
) -> (String, Vec<Placeholder<ReadInput>>) {
    let text = Text::new(model, binding);
    let root = text.row(entity);
    let (joins, rows) = text.joins(clauses.predicate, root);
    let cells = match projection {
        Projection::Rows(select) => select.branch(&text, root, clauses.sort_keys),
        Projection::Identity => SelectList::identity(&text, root),
    };
    let mut sql = format!("select {cells} from {}{joins}", text.source(root));
    let guard = family_tags(entity).filter(|tags| tags.guarded);
    let condition = (clauses.predicate.predicate != PredicateShape::Constant(true)).then(|| {
        let scoped = Scoped {
            rows: &rows,
            joined: clauses.predicate,
        };
        let condition = text.term(&clauses.predicate.predicate, &scoped);
        let conjoined =
            guard.is_some() || matches!(continued, Continued::After(_) | Continued::NullTail);
        if conjoined && disjunctive(&clauses.predicate.predicate) {
            format!("({condition})")
        } else {
            condition
        }
    });
    let parent_keys = clauses.parent_keys.map(|member| {
        let element = entity.member(member).neutral_type();
        let placeholder = Placeholder::Array(element, ReadInput::ParentKey);
        text.membership(&text.column(root, member), element, placeholder)
    });
    let seek = match continued {
        Continued::Start => None,
        Continued::After(nulls) => Some(text.seek(root, clauses.sort_keys, nulls)),
        Continued::NullTail => Some(format!(
            "{} is null",
            text.column(root, clauses.sort_keys[0].member)
        )),
    };
    let guard = guard.map(|guard| {
        let column = text.qualified(root, guard.column);
        let tags: Vec<&str> = guard
            .tags
            .iter()
            .map(|&tag| text.placeholder(Placeholder::Fixed(tag.clone())))
            .collect();
        match tags[..] {
            [tag] => format!("{column} = {tag}"),
            _ => format!("{column} in ({})", tags.join(", ")),
        }
    });
    let conditions: Vec<String> = condition
        .into_iter()
        .chain(parent_keys)
        .chain(seek)
        .chain(guard)
        .collect();
    if !conditions.is_empty() {
        let _ = write!(sql, " where {}", conditions.join(" and "));
    }
    sql.push_str(&text.order_by(root, clauses.sort_keys));
    match clauses.window {
        Window::Whole => {}
        Window::Limit | Window::Stream { .. } => {
            let _ = write!(
                sql,
                " limit {}",
                text.placeholder(Placeholder::Scalar(ReadInput::RowCount))
            );
        }
        Window::LimitOffset => {
            let _ = write!(
                sql,
                " limit {} offset {}",
                text.placeholder(Placeholder::Scalar(ReadInput::RowCount)),
                text.placeholder(Placeholder::Scalar(ReadInput::Offset))
            );
        }
    }
    if clauses.lock == ReadLock::Shared {
        let _ = write!(sql, " {}", binding.dialect().shared_lock_clause(root.alias));
    }
    text.finish(&sql)
}

/// The result alias of each of `count` captured sort-key values: the first
/// `parallax_seek_N` names from `N = 0` that no column of the model spells,
/// so a capture never shares a result key with a column a read returns.
fn capture_aliases(model: &DomainModel, count: usize) -> Vec<String> {
    let reserved: HashSet<&str> = model
        .entities()
        .filter_map(|entity| entity.owned_table())
        .flat_map(|table| table.columns().iter().map(Column::name))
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
