//! The read renderer: a read's select list, its stream-page seek branches,
//! the locking select that joins an unlocked candidate relation back to its
//! table, and the locking union that encloses each branch's lock.

use std::borrow::Cow;
use std::collections::HashSet;
use std::fmt::Write as _;

use super::text::{
    FamilyTags, Row, Scoped, Text, key_columns, key_join, member_column, nulls_last, ordering,
    tag_guard,
};
use super::{Placeholder, ReadInput, ReadLock, StatementTemplate, Window};
use crate::database_binding::ResolvedBinding;
use crate::dialect::Dialect;
use crate::inheritance::ConcreteSelection;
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
        let spellings: Vec<&str> = (0..mapping.cells())
            .map(|cell| {
                let column = mapping.tables().iter().find_map(|table| table.column(cell));
                column.map_or_else(|| unreachable!(), Column::name)
            })
            .collect();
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
        let nulls = (0..mapping.cells())
            .map(|cell| {
                let stored = mapping.concretes().iter().find_map(|concrete| {
                    let member = concrete.member_cells.iter().position(|&at| at == cell)?;
                    Some(
                        model
                            .entity_by_id(concrete.entity)
                            .member(MemberPosition::new(member)),
                    )
                });
                let attribute = stored.unwrap_or_else(|| unreachable!());
                dialect.typed_null(attribute.neutral_type(), attribute.max_length())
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
        text: &Text<'m>,
        row: Row<'m>,
        table: usize,
        order: &[MemberSortKey],
    ) -> String {
        let cells: Vec<String> = match &self.union {
            None => self
                .cell_columns()
                .map(|column| text.qualified(row, column))
                .collect(),
            Some(union) => {
                let mapped = &self.mapping.tables()[table];
                let alias = |name: &str| {
                    let quoted = text.dialect().quote(name).into_owned();
                    text.verbatim(Cow::Owned(quoted))
                };
                let variant = union.variants[table].replace('\'', "''");
                (0..self.mapping.cells())
                    .map(|cell| {
                        let named = &union.aliases[cell];
                        match mapped.column(cell) {
                            Some(column) if column.name() == named => text.qualified(row, column),
                            Some(column) => {
                                format!("{} {}", text.qualified(row, column), alias(named))
                            }
                            None => format!("{} {}", union.nulls[cell], alias(named)),
                        }
                    })
                    .chain(std::iter::once(format!(
                        "'{}' {FAMILY_VARIANT}",
                        text.verbatim(Cow::Owned(variant))
                    )))
                    .collect()
            }
        };
        cells
            .into_iter()
            .chain(order.iter().zip(self.capture_aliases).map(|(term, alias)| {
                let column = text.owned_column(row, term.entity, term.member);
                format!("{column} {alias}")
            }))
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

    /// The result alias, quoted, of the cell holding `member` of a union's
    /// rows, which every concrete the read selects stores in one cell.
    fn union_alias(
        &self,
        member: MemberPosition,
        union: &UnionCells<'_>,
        dialect: &Dialect,
    ) -> String {
        let cell = self.mapping.concretes()[0].member_cells[member.index()];
        dialect.quote(&union.aliases[cell]).into_owned()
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
        model
            .entity_by_id(concrete.entity)
            .key_members()
            .map(|member| {
                dialect
                    .quote(&union.aliases[concrete.member_cells[member.index()]])
                    .into_owned()
            })
            .chain(std::iter::once(FAMILY_VARIANT.to_owned()))
            .map(|cell| format!("u.{cell}"))
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// The cells read through the enclosing select `u` of a union: each
    /// cell's result alias and the variant spelling, then each sort key of
    /// `order` captured from its cell under its capture alias.
    fn union_through(
        &self,
        union: &UnionCells<'_>,
        order: &[MemberSortKey],
        dialect: &Dialect,
    ) -> String {
        union
            .aliases
            .iter()
            .map(|cell| format!("u.{}", dialect.quote(cell)))
            .chain(std::iter::once(format!("u.{FAMILY_VARIANT}")))
            .chain(order.iter().zip(self.capture_aliases).map(|(term, alias)| {
                format!(
                    "u.{} {alias}",
                    self.union_alias(term.member, union, dialect)
                )
            }))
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
        text: &Text<'m>,
        row: Row<'m>,
        concrete: usize,
        union: &UnionCells<'m>,
    ) -> String {
        let mapped = &self.mapping.concretes()[concrete];
        let quoted = |name: &str| {
            let name = text.dialect().quote(name).into_owned();
            text.verbatim(Cow::Owned(name))
        };
        let variant = union.variants[mapped.table].replace('\'', "''");
        row.entity
            .key_members()
            .map(|member| {
                let column = member_column(row.entity, member).unwrap_or_else(|| unreachable!());
                let cell = &union.aliases[mapped.member_cells[member.index()]];
                format!(
                    "{CANDIDATES}.{} = {}",
                    quoted(cell),
                    text.qualified(row, column)
                )
            })
            .chain(std::iter::once(format!(
                "{CANDIDATES}.{FAMILY_VARIANT} = '{}'",
                text.verbatim(Cow::Owned(variant))
            )))
            .collect::<Vec<_>>()
            .join(" and ")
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
/// every cell and the variant spelling of its table's concrete, and each
/// locking inside an enclosure of its own where the read locks. A read of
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
/// term that its range leaves out.
fn two_part_seek(
    model: &DomainModel,
    clauses: &Clauses<'_>,
    nulls: &[bool],
    dialect: &Dialect,
) -> bool {
    !nulls[0] && nulls_last(model, &clauses.sort_keys[0], dialect)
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
            own_tail: true,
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
                    let order = clauses
                        .sort_keys
                        .iter()
                        .zip(select.capture_aliases)
                        .map(|(term, alias)| {
                            let nullable = model
                                .entity_by_id(term.entity)
                                .member(term.member)
                                .nullable();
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
/// `union all` of a branch per table, then a second per table where a seek
/// has two parts, each restarting its aliases at `t0` and binding in text
/// order. A read that orders or caps encloses the union in an outer select
/// that orders by the cells' result aliases and caps it, binding the cap
/// after every branch.
///
/// A database takes no lock on a union, so a locking read locks inside its
/// branches, each enclosed in a derived table of its own. An uncapped one
/// locks each branch as it stands. A capped one would lock every row a
/// branch selects, not only those the cap keeps, so it first selects the
/// keys and variant spelling of the rows it keeps in an unlocked candidate
/// relation, and each table's branch joins it back and locks the rows it
/// matches.
fn render_union<'m>(
    model: &'m DomainModel,
    clauses: Clauses<'_>,
    binding: &'m ResolvedBinding,
    (select, union): (&SelectList<'_, 'm>, &UnionCells<'m>),
) -> (String, Vec<Placeholder<ReadInput>>) {
    let dialect = binding.dialect();
    let window: &[ReadInput] = match clauses.window {
        Window::Whole => &[],
        Window::Limit | Window::Stream { .. } => &[ReadInput::RowCount],
        Window::LimitOffset => &[ReadInput::RowCount, ReadInput::Offset],
    };
    let order = union_order(model, clauses.sort_keys, (select, union), dialect);
    if clauses.lock == ReadLock::Shared && !window.is_empty() {
        let (candidates, placeholders) =
            render_union_candidates(model, clauses, binding, (select, union), &order);
        let joined: Vec<String> = (0..select.mapping.concretes().len())
            .map(|concrete| render_union_join_back(model, binding, (select, union), concrete))
            .collect();
        let rows = enclosed(joined);
        let body = if order.is_empty() {
            rows
        } else {
            let cells = select.union_through(union, clauses.sort_keys, dialect);
            wrapped(&cells, &rows, None, &order, "")
        };
        return (
            format!("with {CANDIDATES} as ({candidates}) {body}"),
            placeholders,
        );
    }
    let parts = match clauses.window {
        Window::Stream { seek: Some(nulls) } if two_part_seek(model, &clauses, nulls, dialect) => {
            vec![Continued::After(nulls), Continued::NullTail]
        }
        Window::Stream { seek: Some(nulls) } => vec![Continued::After(nulls)],
        Window::Whole | Window::Limit | Window::LimitOffset | Window::Stream { seek: None } => {
            vec![Continued::Start]
        }
    };
    let (branches, placeholders): (Vec<String>, Vec<_>) = parts
        .into_iter()
        .flat_map(|continued| union_branches(model, select, continued))
        .map(|branch| render_branch(model, clauses, binding, branch))
        .unzip();
    let mut placeholders: Vec<Placeholder<ReadInput>> =
        placeholders.into_iter().flatten().collect();
    let union_all = if clauses.lock == ReadLock::Shared {
        enclosed(branches)
    } else {
        branches.join(" union all ")
    };
    placeholders.extend(window.iter().map(|&input| Placeholder::Scalar(input)));
    if order.is_empty() && window.is_empty() {
        return (union_all, placeholders);
    }
    (
        wrapped(
            &select.through("u", dialect),
            &union_all,
            None,
            &order,
            window_tail(window),
        ),
        placeholders,
    )
}

/// One branch per table of the mapping's concretes, each starting where
/// `continued` says.
fn union_branches<'s, 'a, 'm>(
    model: &'m DomainModel,
    select: &'s SelectList<'a, 'm>,
    continued: Continued<'s>,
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
            own_tail: false,
        })
}

/// The `order by` terms of a union's enclosing select: each sort key over
/// its cell's result alias.
fn union_order(
    model: &DomainModel,
    order: &[MemberSortKey],
    (select, union): (&SelectList<'_, '_>, &UnionCells<'_>),
    dialect: &Dialect,
) -> Vec<String> {
    order
        .iter()
        .map(|term| {
            let alias = select.union_alias(term.member, union, dialect);
            let nullable = model
                .entity_by_id(term.entity)
                .member(term.member)
                .nullable();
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

/// The unlocked candidate relation of a capped locking union: the unlocked
/// union of a branch per table, projecting no capture, enclosed as `u`,
/// conditioned by a stream page's seek over the cells' result aliases,
/// ordered by `order` and capped, and projecting the identity cells alone.
/// Where the seek has two parts, each is such an enclosing select capturing
/// its sort keys and capped of its own, and the union of the two is ordered
/// by those captures and capped again.
fn render_union_candidates<'m>(
    model: &'m DomainModel,
    clauses: Clauses<'_>,
    binding: &'m ResolvedBinding,
    (select, union): (&SelectList<'_, 'm>, &UnionCells<'m>),
    order: &[String],
) -> (String, Vec<Placeholder<ReadInput>>) {
    let dialect = binding.dialect();
    let uncaptured = Clauses {
        lock: ReadLock::None,
        sort_keys: &[],
        ..clauses
    };
    let mut placeholders = Vec::new();
    let union_all = |placeholders: &mut Vec<Placeholder<ReadInput>>| {
        let (branches, bound): (Vec<String>, Vec<_>) =
            union_branches(model, select, Continued::Start)
                .map(|branch| render_branch(model, uncaptured, binding, branch))
                .unzip();
        placeholders.extend(bound.into_iter().flatten());
        branches.join(" union all ")
    };
    let column =
        |term: &MemberSortKey| format!("u.{}", select.union_alias(term.member, union, dialect));
    let condition = |continued, placeholders: &mut Vec<Placeholder<ReadInput>>| {
        let text = Text::new(model, binding);
        let condition = match continued {
            Continued::After(nulls) => text.seek_over(column, clauses.sort_keys, nulls),
            Continued::Start | Continued::NullTail => {
                format!("{} is null", column(&clauses.sort_keys[0]))
            }
        };
        placeholders.extend(text.finish("").1);
        condition
    };
    let identity = select.union_identity(union, model, dialect);
    let row_count = || Placeholder::Scalar(ReadInput::RowCount);
    let relation = match clauses.window {
        Window::Stream { seek: Some(nulls) } if two_part_seek(model, &clauses, nulls, dialect) => {
            let captured = select.union_through(union, clauses.sort_keys, dialect);
            let mut arm = |continued| {
                let rows = union_all(&mut placeholders);
                let seek = condition(continued, &mut placeholders);
                placeholders.push(row_count());
                format!(
                    "({})",
                    wrapped(&captured, &rows, Some(&seek), order, " limit ?")
                )
            };
            let arms = format!(
                "{} union all {}",
                arm(Continued::After(nulls)),
                arm(Continued::NullTail)
            );
            let by_capture: Vec<String> = clauses
                .sort_keys
                .iter()
                .zip(select.capture_aliases)
                .map(|(term, alias)| {
                    let nullable = model
                        .entity_by_id(term.entity)
                        .member(term.member)
                        .nullable();
                    ordering(&format!("u.{alias}"), term, nullable, dialect)
                })
                .collect();
            placeholders.push(row_count());
            wrapped(&identity, &arms, None, &by_capture, " limit ?")
        }
        Window::Stream { seek: Some(nulls) } => {
            let rows = union_all(&mut placeholders);
            let seek = condition(Continued::After(nulls), &mut placeholders);
            placeholders.push(row_count());
            wrapped(&identity, &rows, Some(&seek), order, " limit ?")
        }
        Window::Whole | Window::Limit | Window::LimitOffset | Window::Stream { seek: None } => {
            let rows = union_all(&mut placeholders);
            let window: &[ReadInput] = match clauses.window {
                Window::LimitOffset => &[ReadInput::RowCount, ReadInput::Offset],
                _ => &[ReadInput::RowCount],
            };
            placeholders.extend(window.iter().map(|&input| Placeholder::Scalar(input)));
            wrapped(&identity, &rows, None, order, window_tail(window))
        }
    };
    (relation, placeholders)
}

/// The select enclosing `union` as `u`, projecting `cells` from it,
/// conditioned by `condition`, ordered by `order` and ending with `tail`.
fn wrapped(
    cells: &str,
    union: &str,
    condition: Option<&str>,
    order: &[String],
    tail: &str,
) -> String {
    let mut sql = format!("select {cells} from ({union}) u");
    if let Some(condition) = condition {
        let _ = write!(sql, " where {condition}");
    }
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
/// unlocked branch does, without capturing, and takes the shared lock on
/// them. It binds nothing, and restarts the alias sequence, as every branch
/// does.
fn render_union_join_back<'m>(
    model: &'m DomainModel,
    binding: &'m ResolvedBinding,
    (select, union): (&SelectList<'_, 'm>, &UnionCells<'m>),
    concrete: usize,
) -> String {
    let mapped = &select.mapping.concretes()[concrete];
    let text = Text::new(model, binding);
    let root = text.row(model.entity_by_id(mapped.entity));
    let sql = format!(
        "select {} from {CANDIDATES} join {} on {} {}",
        select.branch(&text, root, mapped.table, &[]),
        text.source(root),
        select.union_join_back(&text, root, concrete, union),
        binding.dialect().shared_lock_clause(root.alias),
    );
    text.finish(&sql).0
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
    /// Whether it orders and caps its own rows, or leaves that to the
    /// select enclosing the union it is a branch of. A union branch still
    /// locks its own rows, for its enclosure.
    own_tail: bool,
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
        select.branch(&text, root, 0, order),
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
        own_tail,
    } = branch;
    let text = Text::new(model, binding);
    let root = text.row(entity);
    let (joins, rows) = text.joins(clauses.predicate, root);
    let cells = match projection {
        Projection::Rows(select) => select.branch(&text, root, table, clauses.sort_keys),
        Projection::Identity => SelectList::identity(&text, root),
    };
    let mut sql = format!("select {cells} from {}{joins}", text.source(root));
    let condition = (clauses.predicate.predicate != PredicateShape::Constant(true)).then(|| {
        let scoped = Scoped {
            rows: &rows,
            joined: clauses.predicate,
        };
        let condition = text.top(&clauses.predicate.predicate, &scoped);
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
        Continued::NullTail => {
            let first = &clauses.sort_keys[0];
            Some(format!(
                "{} is null",
                text.owned_column(root, first.entity, first.member)
            ))
        }
    };
    let guard = guard.map(|guard| text.tag_test(root, guard));
    let conditions: Vec<String> = condition
        .into_iter()
        .chain(parent_keys)
        .chain(seek)
        .chain(guard)
        .collect();
    if !conditions.is_empty() {
        let _ = write!(sql, " where {}", conditions.join(" and "));
    }
    if !own_tail {
        if clauses.lock == ReadLock::Shared {
            let _ = write!(sql, " {}", binding.dialect().shared_lock_clause(root.alias));
        }
        return text.finish(&sql);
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
