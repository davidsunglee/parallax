//! The write renderers: keyed inserts, updates and deletes, and grouped
//! effects joined to a source of one row per effect.

use std::borrow::Cow;
use std::fmt::Write as _;

use super::text::key_join;
use super::{Address, Rows, StatementTemplate};
use crate::database_binding::ResolvedBinding;
use crate::dialect::Dialect;
use crate::model::{EntityMetadata, MemberPosition};
use crate::planned_step::Bound;
use crate::storage_layout::SlotContributor;
use crate::value::MemberMask;

/// The kind of write a statement makes, the members it writes, and the rows
/// it opens or addresses.
#[derive(Clone, Copy)]
pub(super) enum Write<'s> {
    Insert(&'s MemberMask, Rows),
    Update(&'s MemberMask, Address),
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
pub(super) fn render_write(
    write: Write<'_>,
    entity: EntityMetadata<'_>,
    binding: &ResolvedBinding,
) -> StatementTemplate {
    let dialect = binding.dialect();
    let columns =
        |written: &dyn Fn(MemberPosition) -> bool| written_columns(entity, dialect, written);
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
        Write::Insert(stated, rows) => {
            let written = columns(&|member| {
                entity.member(member).is_primary_key() || stated.contains(member)
            });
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
        Write::Update(stated, target) => {
            let written = columns(&|member| stated.contains(member));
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

/// The columns of `entity` whose members `written` names, unqualified, in
/// table order.
fn written_columns<'c>(
    entity: EntityMetadata<'c>,
    dialect: &Dialect,
    written: &dyn Fn(MemberPosition) -> bool,
) -> Columns<'c> {
    let slots = entity.layout().map_or(&[][..], |layout| layout.columns());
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
}

/// A grouped effect: an update assigning the `stated` members, or a
/// deletion, of the rows a source of one row per effect joins on the whole
/// key, returning the source ordinal of each row it changed or removed. The
/// source's columns are the key column, then the gate's version, then each
/// assigned column in table order; the assignments read each from its
/// source column, the version advance last.
pub(super) fn render_grouped(
    entity: EntityMetadata<'_>,
    binding: &ResolvedBinding,
    stated: Option<&MemberMask>,
    gate: Option<MemberPosition>,
) -> StatementTemplate {
    let dialect = binding.dialect();
    let table = binding
        .table(entity)
        .map_or("", |table| table.sql_reference());
    let keys = written_columns(entity, dialect, &|member| {
        entity.member(member).is_primary_key()
    });
    let gated = gate.map_or(Columns(Vec::new()), |version| {
        written_columns(entity, dialect, &|member| member == version)
    });
    let assigned = stated.map_or(Columns(Vec::new()), |stated| {
        written_columns(entity, dialect, &|member| stated.contains(member))
    });
    let source_columns = keys.0.len() + gated.0.len() + assigned.0.len();
    let source = format!(
        "unnest({}) with ordinality v({}, ord)",
        [&keys, &gated, &assigned]
            .iter()
            .map(|columns| columns.arrays(entity, dialect))
            .filter(|arrays| !arrays.is_empty())
            .collect::<Vec<_>>()
            .join(", "),
        (1..=source_columns)
            .map(|column| format!("c{column}"))
            .collect::<Vec<_>>()
            .join(", "),
    );
    let mut predicate = key_join(entity, dialect, |place, column| {
        format!("t.{column} = v.c{}", place + 1)
    });
    if let Some((column, _)) = gated.0.first() {
        let _ = write!(predicate, " and t.{column} = v.c{}", keys.0.len() + 1);
    }
    let bound: Box<[Bound]> = keys
        .bound(Bound::Each)
        .chain(gated.bound(|_| Bound::EachGate))
        .chain(assigned.bound(Bound::Each))
        .collect();
    let sql = match stated {
        Some(_) => {
            let first = keys.0.len() + gated.0.len() + 1;
            let (advance, rest): (Vec<_>, Vec<_>) = assigned
                .0
                .iter()
                .enumerate()
                .map(|(index, (column, member))| {
                    (format!("{column} = v.c{}", first + index), member)
                })
                .partition(|(_, member)| entity.version_member() == Some(**member));
            let assignments = rest
                .into_iter()
                .chain(advance)
                .map(|(assignment, _)| assignment)
                .collect::<Vec<_>>()
                .join(", ");
            format!(
                "update {table} t set {assignments} from {source} where {predicate} returning v.ord"
            )
        }
        None => format!("delete from {table} t using {source} where {predicate} returning v.ord"),
    };
    StatementTemplate {
        sql: sql.into(),
        member_cells: Box::default(),
        coordinate_cells: Box::default(),
        bound,
        read_binds: Box::default(),
    }
}
