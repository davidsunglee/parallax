//! The read renderer: a read's select list, its stream-page seek branches,
//! the locking select that joins an unlocked candidate relation back to its
//! table, and the union of concrete tables, which bounds each branch under
//! a cap and encloses each branch's lock.

mod partition;

use std::borrow::Cow;
use std::collections::HashSet;
use std::fmt::Write as _;

use super::predicate::{AliasedScope, ScopeRows};
use super::temporal::temporal_terms;
use super::text::{
    AliasedRow, FamilyTags, Read, SelectBuilder, direct, key_columns, key_join, nulls_last,
    ordering, tag_guard,
};
use super::{Placeholder, ReadInput, ReadLock, StatementTemplate, Window};
use crate::database_binding::ResolvedBinding;
use crate::dialect::Dialect;
use crate::inheritance::ConcreteSelection;
use crate::model::{DomainModel, EntityMetadata, FieldPosition};
use crate::object_query::{FieldSortKey, TemporalSelections};
use crate::predicate::{JoinedPredicate, PredicateShape};
use crate::storage_layout::{
    Column, ColumnType, ConcreteSelectionMapping, FieldPlacement, MappedConcrete,
};

/// What a read's statement says past its select list.
#[derive(Clone, Copy)]
pub(super) struct Clauses<'s> {
    pub(super) predicate: &'s JoinedPredicate,
    pub(super) parent_keys: Option<FieldPosition>,
    pub(super) sort_keys: &'s [FieldSortKey],
    pub(super) temporal: &'s TemporalSelections<()>,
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
/// The prefix of the result alias a union cell takes where its column's own
/// name cannot serve.
const ATTRIBUTE: &str = "parallax_attr_";
/// The result alias of the variant spelling each branch of a union
/// projects.
const FAMILY_VARIANT: &str = "family_variant";
/// The name of the unlocked candidate relation a capped locking union
/// declares ahead of its statement.
const CANDIDATES: &str = "p";

/// What a read projects: the cells of its concrete selection's mapping, the
/// variant spelling of a union's branch, then the sort-key values a stream
/// page captures, each under its alias. Every projected list of a read and
/// every result cell its template names come from here.
struct SelectList<'a, 'm> {
    mapping: &'a ConcreteSelectionMapping<'m>,
    capture_aliases: &'a [String],
    /// What a union of the mapping's tables projects besides, where it
    /// reads more than one.
    union: Option<UnionCells<'m>>,
}

/// What each branch of a union projects beyond its table's columns.
struct UnionCells<'m> {
    /// Each cell's result alias, the same in every branch.
    aliases: Box<[String]>,
    /// Each cell's null, cast to its column's type, which a branch whose
    /// table stores no column for the cell projects in its place.
    nulls: Box<[String]>,
    /// Each table's concrete's variant spelling.
    variants: Box<[&'m str]>,
}

impl<'m> UnionCells<'m> {
    /// The union cells of `mapping`'s tables. A cell keeps its column's own
    /// name as its result alias only where no other cell's column spells it
    /// and it is not [`FAMILY_VARIANT`]; every other cell takes the first
    /// `parallax_attr_N` that no cell's column spells and no cell took.
    fn of(
        model: &'m DomainModel,
        mapping: &ConcreteSelectionMapping<'m>,
        dialect: &Dialect,
    ) -> Self {
        let columns: Vec<&Column> = (0..mapping.cells())
            .map(|cell| {
                let column = mapping.tables().iter().find_map(|table| table.column(cell));
                column.unwrap_or_else(|| unreachable!("some table stores each cell"))
            })
            .collect();
        let spellings: Vec<&str> = columns.iter().map(|column| column.name()).collect();
        let mut internal = (0..)
            .map(|index| format!("{ATTRIBUTE}{index}"))
            .filter(|alias| !spellings.contains(&alias.as_str()) && alias != FAMILY_VARIANT);
        let aliases = spellings
            .iter()
            .map(|&name| {
                let unique = spellings.iter().filter(|&&other| other == name).count() == 1;
                if unique && name != FAMILY_VARIANT {
                    name.to_owned()
                } else {
                    internal.next().unwrap_or_else(|| unreachable!())
                }
            })
            .collect();
        let nulls = columns
            .iter()
            .map(|column| match column.data_type() {
                ColumnType::Scalar {
                    neutral_type,
                    max_length,
                } => dialect.typed_null(neutral_type, max_length),
                ColumnType::Document => dialect.document_null(),
            })
            .collect();
        let variants = mapping
            .concretes()
            .iter()
            .map(|concrete| {
                let placement = model.entity_by_id(concrete.entity).placement();
                let variant = placement.and_then(|placement| placement.variant());
                variant.unwrap_or_else(|| unreachable!())
            })
            .collect();
        Self {
            aliases,
            nulls,
            variants,
        }
    }
}

impl<'m> SelectList<'_, 'm> {
    /// The columns each result cell takes from the one table read.
    fn cell_columns(&self) -> impl Iterator<Item = &'m Column> + '_ {
        let table = &self.mapping.tables()[0];
        (0..self.mapping.cells()).filter_map(|cell| table.column(cell))
    }

    /// One branch's cells over `row`, which reads the mapping's table at
    /// `table`: each column qualified by its alias, a union's null where
    /// the table stores none and the branch's variant spelling, then the
    /// column of each captured sort key under its alias.
    fn branch(
        &self,
        builder: &SelectBuilder<'m>,
        row: AliasedRow<'m>,
        table: usize,
        order: &[FieldSortKey],
    ) -> String {
        let cells: Vec<String> = match &self.union {
            None => self
                .cell_columns()
                .map(|column| builder.qualified(row, column))
                .collect(),
            Some(union) => {
                let mapped = &self.mapping.tables()[table];
                let alias = |name: &str| {
                    let quoted = builder.dialect().quote(name).into_owned();
                    builder.verbatim(Cow::Owned(quoted))
                };
                let variant = union.variants[table].replace('\'', "''");
                (0..self.mapping.cells())
                    .map(|cell| {
                        let named = &union.aliases[cell];
                        match mapped.column(cell) {
                            Some(column) if column.name() == named => {
                                builder.qualified(row, column)
                            }
                            Some(column) => {
                                format!("{} {}", builder.qualified(row, column), alias(named))
                            }
                            None => format!("{} {}", union.nulls[cell], alias(named)),
                        }
                    })
                    .chain(std::iter::once(format!(
                        "'{}' {FAMILY_VARIANT}",
                        builder.verbatim(Cow::Owned(variant))
                    )))
                    .collect()
            }
        };
        cells
            .into_iter()
            .chain(
                order
                    .iter()
                    .zip(self.capture_aliases)
                    .map(|(term, alias)| format!("{} {alias}", builder.sort_value(row, term))),
            )
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// The same cells read through the enclosing select `alias` names.
    fn through(&self, alias: &str, dialect: &Dialect) -> String {
        let cells: Vec<String> = match &self.union {
            None => self
                .cell_columns()
                .map(|column| dialect.quote(column.name()).into_owned())
                .collect(),
            Some(union) => union
                .aliases
                .iter()
                .map(|cell| dialect.quote(cell).into_owned())
                .chain(std::iter::once(FAMILY_VARIANT.to_owned()))
                .collect(),
        };
        cells
            .into_iter()
            .chain(self.capture_aliases.iter().cloned())
            .map(|cell| format!("{alias}.{cell}"))
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// The value of `term`'s field a union's rows hold as `term` orders it,
    /// read through the enclosing select `u`: the cell holding it, which
    /// every concrete the read selects stores in one, or the key of its
    /// shared document's cell that holds it.
    fn union_value(
        &self,
        model: &DomainModel,
        term: &FieldSortKey,
        union: &UnionCells<'_>,
        dialect: &Dialect,
    ) -> String {
        let concrete = &self.mapping.concretes()[0];
        let cell = concrete.field_cells[term.field.index()];
        let value = format!("u.{}", dialect.quote(&union.aliases[cell]));
        let entity = model.entity_by_id(concrete.entity);
        let placement = entity
            .mapping()
            .map(|mapping| mapping.placement(term.field));
        let Some(FieldPlacement::DocumentKey { key, .. }) = placement else {
            return value;
        };
        let neutral_type = entity.field(term.field).neutral_type();
        dialect.typed_cast(&dialect.text_path(&value, &[key]), neutral_type)
    }

    /// The cells a union's candidate relation projects through its
    /// enclosing select: the result alias of each key cell, in key order,
    /// then the variant spelling.
    fn union_identity(
        &self,
        union: &UnionCells<'_>,
        model: &DomainModel,
        dialect: &Dialect,
    ) -> String {
        let concrete = &self.mapping.concretes()[0];
        key_columns(model.entity_by_id(concrete.entity))
            .map(|(field, _)| {
                dialect
                    .quote(&union.aliases[concrete.field_cells[field.index()]])
                    .into_owned()
            })
            .chain(std::iter::once(FAMILY_VARIANT.to_owned()))
            .map(|cell| format!("u.{cell}"))
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// The match of `row`, which reads the table of the mapping's concrete
    /// at `concrete`, to the union's candidate relation: each key column to
    /// the candidate's cell for it, in key order, then the candidate's
    /// variant spelling to the concrete's own, so a key another concrete's
    /// table also stores is never matched.
    fn union_join_back(
        &self,
        builder: &SelectBuilder<'m>,
        row: AliasedRow<'m>,
        concrete: usize,
        union: &UnionCells<'m>,
    ) -> String {
        let mapped = &self.mapping.concretes()[concrete];
        let quoted = |name: &str| {
            let name = builder.dialect().quote(name).into_owned();
            builder.verbatim(Cow::Owned(name))
        };
        let variant = union.variants[mapped.table].replace('\'', "''");
        let keys = key_join(row.entity, builder.dialect(), |_, field, column| {
            let cell = &union.aliases[mapped.field_cells[field.index()]];
            format!(
                "{CANDIDATES}.{} = {}.{}",
                quoted(cell),
                row.alias,
                builder.verbatim(column)
            )
        });
        format!(
            "{keys} and {CANDIDATES}.{FAMILY_VARIANT} = '{}'",
            builder.verbatim(Cow::Owned(variant))
        )
    }

    /// The cells a candidate relation projects over `row`: the identity
    /// cells alone, its key columns.
    fn identity(builder: &SelectBuilder<'m>, row: AliasedRow<'m>) -> String {
        key_columns(row.entity)
            .map(|(_, column)| builder.qualified(row, column))
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// The match of `row` to the candidate relation `candidates` names on
    /// every identity cell, which the relation projects under its column's
    /// own name.
    fn join_back(builder: &SelectBuilder<'m>, row: AliasedRow<'m>, candidates: &str) -> String {
        key_join(row.entity, builder.dialect(), |_, _, column| {
            let column = builder.verbatim(column);
            format!("{candidates}.{column} = {}.{column}", row.alias)
        })
    }

    /// Each concrete with its fields' cells, each capture's cell, in term
    /// order, and the cell naming each row's concrete, where the read
    /// projects one: a shared table's tag, or a union's variant spelling.
    fn template_cells(&self) -> (Box<[MappedConcrete]>, Box<[usize]>, Option<usize>) {
        let cells = self.mapping.cells();
        let variant = self.union.as_ref().map(|_| cells);
        let captured = cells + usize::from(variant.is_some());
        (
            self.mapping.concretes().into(),
            (captured..captured + self.capture_aliases.len()).collect(),
            self.mapping.tag_cell().or(variant),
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
/// on a union's branches, so a locking read of one table with an offset, or
/// with two branches, selects its rows unlocked and locks them in an outer
/// select that joins them back to the table.
///
/// A read of concretes stored in tables of their own is a union of one
/// branch per table, or two where a seek has two parts, each projecting
/// every cell and the variant spelling of its table's concrete, each
/// bounded by the rows its union's window can reach where the read caps,
/// and each locking inside an enclosure of its own where the read locks. A read of
/// one such concrete reads its table alone, and a read of a family's
/// shared table tests each row's tag against the concretes it selects,
/// unless it is the unnarrowed read of the family's root.
pub(super) fn render_read<'m>(
    model: &'m DomainModel,
    selection: &ConcreteSelection,
    clauses: Clauses<'_>,
    binding: &'m ResolvedBinding,
) -> StatementTemplate {
    let declared = model.entity_by_id(selection.entity);
    let mapping = ConcreteSelectionMapping::of(declared, &selection.concretes);
    let guard = tag_guard(declared, &selection.concretes, selection.authored);
    let entity = match &*selection.concretes {
        [concrete]
            if declared
                .placement()
                .is_some_and(|placement| !placement.table_per_hierarchy()) =>
        {
            model.entity_by_id(*concrete)
        }
        _ => declared,
    };
    let captures = match clauses.window {
        Window::Stream { .. } => capture_aliases(model, clauses.sort_keys.len()),
        Window::Whole | Window::Limit | Window::LimitOffset => Vec::new(),
    };
    let select = SelectList {
        mapping: &mapping,
        capture_aliases: &captures,
        union: (mapping.tables().len() > 1)
            .then(|| UnionCells::of(model, &mapping, binding.dialect())),
    };
    let (sql, placeholders) = match &select.union {
        Some(union) => render_union(model, clauses, binding, (&select, union)),
        None if partition::partitioned(entity, &clauses) => partition::render_partitioned(
            model,
            (entity, &selection.concretes),
            clauses,
            binding,
            &select,
        ),
        None => render_one_table(model, (entity, guard.as_ref()), clauses, binding, &select),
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

/// Whether a stream page's seek after a coordinate whose carriers are null
/// where `nulls` says has a second part, reading the nulls of the leading
/// term that the range over its column leaves out.
fn two_part_seek(
    model: &DomainModel,
    clauses: &Clauses<'_>,
    nulls: &[bool],
    dialect: &Dialect,
) -> bool {
    !nulls[0]
        && direct(model, &clauses.sort_keys[0])
        && nulls_last(model, &clauses.sort_keys[0], dialect)
}

/// The statement of a read whose concretes one table stores.
fn render_one_table<'m>(
    model: &'m DomainModel,
    (entity, guard): (EntityMetadata<'m>, Option<&FamilyTags<'m>>),
    clauses: Clauses<'_>,
    binding: &'m ResolvedBinding,
    select: &SelectList<'_, 'm>,
) -> (String, Vec<Placeholder<ReadInput>>) {
    let unlocked = Clauses {
        lock: ReadLock::None,
        ..clauses
    };
    let branch = |clauses, projection, continued| {
        let branch = Branch {
            entity,
            guard,
            table: 0,
            projection,
            continued,
            tail: Tail::Own,
        };
        render_branch(model, clauses, binding, branch)
    };
    let rows = Projection::Rows(select);
    match (clauses.window, clauses.lock) {
        (Window::Stream { seek: Some(nulls) }, lock)
            if two_part_seek(model, &clauses, nulls, binding.dialect()) =>
        {
            let (ordinary, mut placeholders) = branch(unlocked, rows, Continued::After(nulls));
            let (tail, tail_placeholders) = branch(unlocked, rows, Continued::NullTail);
            placeholders.extend(tail_placeholders);
            placeholders.push(Placeholder::Scalar(ReadInput::RowCount));
            let union = format!("(({ordinary}) union all ({tail}))");
            let sql = match lock {
                ReadLock::None => {
                    let dialect = binding.dialect();
                    let order = capture_order(model, clauses.sort_keys, select, dialect);
                    format!(
                        "select {} from {union} u order by {} limit ?",
                        select.through("u", dialect),
                        order.join(", ")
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
                        (candidates, select),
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
                (candidates, select),
            );
            (sql, placeholders)
        }
        _ => branch(clauses, rows, Continued::Start),
    }
}

/// The statement of a read of concretes stored in tables of their own: the
/// `union all` of a branch per table, each restarting its aliases at `t0`
/// and binding in text order. A read that orders or caps encloses the union
/// in an outer select that orders by the cells' result aliases, or a stream
/// page's by its captures, and caps it, binding the cap after every branch.
///
/// A database takes no lock on a union, so a locking read locks inside its
/// branches, each enclosed in a derived table of its own. An uncapped one
/// locks each branch as it stands. A capped one would lock every row a
/// branch selects, not only those the cap keeps, so it first selects the
/// keys and variant spelling of the rows it keeps in an unlocked candidate
/// relation, the unlocked read itself, and each table's branch joins it back
/// and locks the rows it matches.
fn render_union<'m>(
    model: &'m DomainModel,
    clauses: Clauses<'_>,
    binding: &'m ResolvedBinding,
    (select, union): (&SelectList<'_, 'm>, &UnionCells<'m>),
) -> (String, Vec<Placeholder<ReadInput>>) {
    if clauses.lock == ReadLock::None {
        return render_unlocked_union(model, clauses, binding, (select, union), Outer::Rows);
    }
    let dialect = binding.dialect();
    let (with, rows, placeholders) = if matches!(clauses.window, Window::Whole) {
        let (branches, placeholders): (Vec<String>, Vec<_>) =
            union_branches(model, select, Continued::Start, Tail::Enclosed)
                .map(|branch| render_branch(model, clauses, binding, branch))
                .unzip();
        (
            String::new(),
            enclosed(branches),
            placeholders.into_iter().flatten().collect(),
        )
    } else {
        let unlocked = Clauses {
            lock: ReadLock::None,
            ..clauses
        };
        let (candidates, placeholders) =
            render_unlocked_union(model, unlocked, binding, (select, union), Outer::Identity);
        let joined: Vec<String> = (0..select.mapping.concretes().len())
            .map(|concrete| {
                render_union_join_back(model, binding, clauses.sort_keys, (select, union), concrete)
            })
            .collect();
        (
            format!("with {CANDIDATES} as ({candidates}) "),
            enclosed(joined),
            placeholders,
        )
    };
    let order = outer_order(model, clauses, (select, union), dialect);
    let body = if order.is_empty() {
        rows
    } else {
        wrapped(&select.through("u", dialect), &rows, &order, "")
    };
    (format!("{with}{body}"), placeholders)
}

/// What the outer select of an unlocked union projects.
#[derive(Clone, Copy)]
enum Outer {
    /// The select list's cells.
    Rows,
    /// The result alias of each key cell, in key order, then the variant
    /// spelling: a capped locking union's candidate relation.
    Identity,
}

/// The unlocked statement of a read of concretes stored in tables of their
/// own, projecting what `outer` says. A stream page captures its sort keys
/// and seeks in each branch, and a seek with two parts adds a second run of
/// branches, one per table, reading the nulls its range leaves out. A capped
/// read bounds each branch, ordered as the outer select orders, by the rows
/// its window can reach, so each table stops at its own first rows.
fn render_unlocked_union<'m>(
    model: &'m DomainModel,
    clauses: Clauses<'_>,
    binding: &'m ResolvedBinding,
    (select, union): (&SelectList<'_, 'm>, &UnionCells<'m>),
    outer: Outer,
) -> (String, Vec<Placeholder<ReadInput>>) {
    let dialect = binding.dialect();
    let window: &[ReadInput] = match clauses.window {
        Window::Whole => &[],
        Window::Limit | Window::Stream { .. } => &[ReadInput::RowCount],
        Window::LimitOffset => &[ReadInput::RowCount, ReadInput::Offset],
    };
    let parts = match clauses.window {
        Window::Stream { seek: Some(nulls) } if two_part_seek(model, &clauses, nulls, dialect) => {
            vec![Continued::After(nulls), Continued::NullTail]
        }
        Window::Stream { seek: Some(nulls) } => vec![Continued::After(nulls)],
        Window::Whole | Window::Limit | Window::LimitOffset | Window::Stream { seek: None } => {
            vec![Continued::Start]
        }
    };
    let tail = if window.is_empty() {
        Tail::Enclosed
    } else {
        Tail::Bounded
    };
    let (branches, placeholders): (Vec<String>, Vec<_>) = parts
        .into_iter()
        .flat_map(|continued| union_branches(model, select, continued, tail))
        .map(|branch| render_branch(model, clauses, binding, branch))
        .unzip();
    let mut placeholders: Vec<Placeholder<ReadInput>> =
        placeholders.into_iter().flatten().collect();
    placeholders.extend(window.iter().map(|&input| Placeholder::Scalar(input)));
    let order = outer_order(model, clauses, (select, union), dialect);
    let union_all = match tail {
        Tail::Bounded => branches
            .iter()
            .map(|branch| format!("({branch})"))
            .collect::<Vec<_>>()
            .join(" union all "),
        Tail::Own | Tail::Enclosed => branches.join(" union all "),
    };
    let cells = match outer {
        Outer::Rows if order.is_empty() && window.is_empty() => {
            return (union_all, placeholders);
        }
        Outer::Rows => select.through("u", dialect),
        Outer::Identity => select.union_identity(union, model, dialect),
    };
    (
        wrapped(&cells, &union_all, &order, window_tail(window)),
        placeholders,
    )
}

/// One branch per table of the mapping's concretes, each starting where
/// `continued` says and ending as `tail` says.
fn union_branches<'s, 'a, 'm>(
    model: &'m DomainModel,
    select: &'s SelectList<'a, 'm>,
    continued: Continued<'s>,
    tail: Tail,
) -> impl Iterator<Item = Branch<'s, 'a, 'm>> {
    select
        .mapping
        .concretes()
        .iter()
        .map(move |concrete| Branch {
            entity: model.entity_by_id(concrete.entity),
            guard: None,
            table: concrete.table,
            projection: Projection::Rows(select),
            continued,
            tail,
        })
}

/// The `order by` terms of a union's enclosing select: a stream page's sort
/// keys over their captures, any other read's over their cells' result
/// aliases.
fn outer_order(
    model: &DomainModel,
    clauses: Clauses<'_>,
    (select, union): (&SelectList<'_, '_>, &UnionCells<'_>),
    dialect: &Dialect,
) -> Vec<String> {
    match clauses.window {
        Window::Stream { .. } => capture_order(model, clauses.sort_keys, select, dialect),
        Window::Whole | Window::Limit | Window::LimitOffset => clauses
            .sort_keys
            .iter()
            .map(|term| {
                let value = select.union_value(model, term, union, dialect);
                let nullable = model.entity_by_id(term.entity).field(term.field).nullable();
                ordering(&value, term, nullable, dialect)
            })
            .collect(),
    }
}

/// The `order by` terms of a select enclosing branches that capture `order`:
/// each sort key over its capture alias.
fn capture_order(
    model: &DomainModel,
    order: &[FieldSortKey],
    select: &SelectList<'_, '_>,
    dialect: &Dialect,
) -> Vec<String> {
    order
        .iter()
        .zip(select.capture_aliases)
        .map(|(term, alias)| {
            let nullable = model.entity_by_id(term.entity).field(term.field).nullable();
            ordering(&format!("u.{alias}"), term, nullable, dialect)
        })
        .collect()
}

/// The cap and offset clauses binding `window`, with their leading space.
fn window_tail(window: &[ReadInput]) -> &'static str {
    match window {
        [] => "",
        [_] => " limit ?",
        _ => " limit ? offset ?",
    }
}

/// The select enclosing `union` as `u`, projecting `cells` from it, ordered
/// by `order` and ending with `tail`.
fn wrapped(cells: &str, union: &str, order: &[String], tail: &str) -> String {
    let mut sql = format!("select {cells} from ({union}) u");
    if !order.is_empty() {
        let _ = write!(sql, " order by {}", order.join(", "));
    }
    sql.push_str(tail);
    sql
}

/// The `union all` of `branches`, each a locking select, every one enclosed
/// in a derived table of its own, `p1`, `p2`, … in branch order: no database
/// takes a lock on a union's branches themselves.
fn enclosed(branches: Vec<String>) -> String {
    branches
        .into_iter()
        .enumerate()
        .map(|(index, branch)| format!("select * from ({branch}) p{}", index + 1))
        .collect::<Vec<_>>()
        .join(" union all ")
}

/// The locking branch of the mapping's concrete at `concrete` in a capped
/// union: it reads the candidate relation, joins its own table to it on
/// the key and the variant spelling, projects the table's rows as the
/// unlocked branch does, capturing a stream page's sort keys of `order`
/// over them, and takes the shared lock on them. It binds nothing, and
/// restarts the alias sequence, as every branch does.
fn render_union_join_back<'m>(
    model: &'m DomainModel,
    binding: &'m ResolvedBinding,
    order: &[FieldSortKey],
    (select, union): (&SelectList<'_, 'm>, &UnionCells<'m>),
    concrete: usize,
) -> String {
    let mapped = &select.mapping.concretes()[concrete];
    let builder = SelectBuilder::new(model, binding);
    let root = builder.row(model.entity_by_id(mapped.entity));
    let sql = format!(
        "select {} from {CANDIDATES} join {} on {} {}",
        select.branch(&builder, root, mapped.table, order),
        builder.source(root),
        select.union_join_back(&builder, root, concrete, union),
        binding.dialect().shared_lock_clause(root.alias),
    );
    builder.finish(&sql).0
}

/// What a branch's select projects.
#[derive(Clone, Copy)]
enum Projection<'s, 'a, 'm> {
    /// The select list's cells.
    Rows(&'s SelectList<'a, 'm>),
    /// The identity cells alone: a candidate relation's.
    Identity,
}

/// One `select` of a read.
#[derive(Clone, Copy)]
struct Branch<'s, 'a, 'm> {
    /// The entity whose rows it reads: the read's, or in a union the
    /// concrete its table stores.
    entity: EntityMetadata<'m>,
    /// The tag test of the concretes it selects of a table its family
    /// shares.
    guard: Option<&'s FamilyTags<'m>>,
    /// Its table's place among the select list's mapped tables.
    table: usize,
    projection: Projection<'s, 'a, 'm>,
    continued: Continued<'s>,
    tail: Tail,
}

/// How a branch's select ends.
#[derive(Clone, Copy)]
enum Tail {
    /// With a read's own order, window and lock: a read of one table.
    Own,
    /// With its order and the bound of the rows its union's window can
    /// reach: a branch of a capped union, which its enclosing select orders
    /// and caps again.
    Bounded,
    /// With nothing its enclosing select orders or caps, but its own lock,
    /// for its enclosure: a branch of an uncapped union.
    Enclosed,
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
/// shared lock on the table's rows alone. It returns no placeholders, so the
/// cap's is its caller's to add after those of `candidates`, and it restarts
/// the alias sequence, as `candidates` did.
fn render_join_back<'m>(
    model: &'m DomainModel,
    entity: EntityMetadata<'m>,
    order: &[FieldSortKey],
    binding: &'m ResolvedBinding,
    (candidates, select): (CandidateRelation, &SelectList<'_, 'm>),
) -> String {
    let builder = SelectBuilder::new(model, binding);
    let root = builder.row(entity);
    let CandidateRelation {
        relation,
        alias,
        capped,
    } = candidates;
    let relation = builder.verbatim(Cow::Owned(relation));
    let mut sql = format!(
        "select {} from {relation} {alias} join {} on {}{}",
        select.branch(&builder, root, 0, order),
        builder.source(root),
        SelectList::join_back(&builder, root, alias),
        builder.order_by(root, order),
    );
    if capped {
        sql.push_str(" limit ?");
    }
    let _ = write!(sql, " {}", binding.dialect().shared_lock_clause(root.alias));
    builder.finish(&sql).0
}

/// One `select` of a read, which projects what `branch` says, and the
/// placeholder of each `?` it writes.
fn render_branch<'m>(
    model: &'m DomainModel,
    clauses: Clauses<'_>,
    binding: &'m ResolvedBinding,
    branch: Branch<'_, '_, 'm>,
) -> (String, Vec<Placeholder<ReadInput>>) {
    let Branch {
        entity,
        guard,
        table,
        projection,
        continued,
        tail,
    } = branch;
    let builder = SelectBuilder::new(model, binding).reading_at(*clauses.temporal);
    let root = builder.row(entity);
    let (joins, rows) = builder.joins(clauses.predicate, root);
    let cells = match projection {
        Projection::Rows(select) => select.branch(&builder, root, table, clauses.sort_keys),
        Projection::Identity => SelectList::identity(&builder, root),
    };
    let mut sql = format!("select {cells} from {}{joins}", builder.source(root));
    let conditions = conditions(&builder, (root, &rows), &clauses, guard, continued);
    if !conditions.is_empty() {
        let _ = write!(sql, " where {}", conditions.join(" and "));
    }
    match tail {
        Tail::Own => {}
        Tail::Bounded => {
            sql.push_str(&builder.order_by(root, clauses.sort_keys));
            let _ = write!(
                sql,
                " limit {}",
                builder.placeholder(Placeholder::Scalar(ReadInput::Prefix))
            );
            return builder.finish(&sql);
        }
        Tail::Enclosed => {
            if clauses.lock == ReadLock::Shared {
                let _ = write!(sql, " {}", binding.dialect().shared_lock_clause(root.alias));
            }
            return builder.finish(&sql);
        }
    }
    sql.push_str(&builder.order_by(root, clauses.sort_keys));
    match clauses.window {
        Window::Whole => {}
        Window::Limit | Window::Stream { .. } => {
            let _ = write!(
                sql,
                " limit {}",
                builder.placeholder(Placeholder::Scalar(ReadInput::RowCount))
            );
        }
        Window::LimitOffset => {
            let _ = write!(
                sql,
                " limit {} offset {}",
                builder.placeholder(Placeholder::Scalar(ReadInput::RowCount)),
                builder.placeholder(Placeholder::Scalar(ReadInput::Offset))
            );
        }
    }
    if clauses.lock == ReadLock::Shared {
        let _ = write!(sql, " {}", binding.dialect().shared_lock_clause(root.alias));
    }
    builder.finish(&sql)
}

/// The conditions of a branch reading `root`, conjoined in order: the user
/// predicate over its scope's `rows`, the parent keys an included position
/// matches, the Temporal Selections' terms, the seek past where a stream
/// `continued`, and the tag test of the concretes a `guard` selects.
fn conditions<'t>(
    builder: &SelectBuilder<'t>,
    (root, rows): (AliasedRow<'t>, &ScopeRows<'t>),
    clauses: &Clauses<'_>,
    guard: Option<&FamilyTags<'t>>,
    continued: Continued<'_>,
) -> Vec<String> {
    let predicate = &clauses.predicate.predicate;
    let condition = (*predicate != PredicateShape::Constant(true)).then(|| {
        let scope = AliasedScope {
            rows,
            joined: clauses.predicate,
        };
        builder.top(predicate, &scope)
    });
    let parent_keys = clauses.parent_keys.map(|field| {
        let element = root.entity.field(field).neutral_type();
        let placeholder = Placeholder::Array(element, ReadInput::ParentKey);
        builder.membership(&builder.column(root, field), element, placeholder)
    });
    let temporal = temporal_terms(builder, root, *clauses.temporal);
    let conjoined = guard.is_some()
        || parent_keys.is_some()
        || !temporal.is_empty()
        || matches!(continued, Continued::After(_) | Continued::NullTail);
    let condition = condition.map(|condition| {
        if conjoined && disjunctive(predicate) {
            format!("({condition})")
        } else {
            condition
        }
    });
    let seek = match continued {
        Continued::Start => None,
        Continued::After(nulls) => {
            let ranged = direct(builder.model, &clauses.sort_keys[0]);
            Some(builder.seek(root, clauses.sort_keys, nulls, ranged))
        }
        Continued::NullTail => {
            let first = &clauses.sort_keys[0];
            Some(format!(
                "{} is null",
                builder.sorted(root, first, Read::Text)
            ))
        }
    };
    let guard = guard.map(|guard| builder.tag_test(root, guard));
    condition
        .into_iter()
        .chain(parent_keys)
        .chain(temporal)
        .chain(seek)
        .chain(guard)
        .collect()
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
