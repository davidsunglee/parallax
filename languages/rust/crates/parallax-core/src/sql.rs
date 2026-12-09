//! SQL: the one renderer of every statement's text from its shape and the
//! model, and the bounded cache that renders each shape once per root.

use std::borrow::Cow;
use std::fmt::Write as _;
use std::num::NonZeroUsize;
use std::sync::Arc;

use crate::cache::LruCache;
use crate::concurrency::ReadLock;
use crate::database_binding::ResolvedBinding;
use crate::dialect::Dialect;
use crate::model::{DomainModel, EntityId, EntityMetadata, MemberPosition};
use crate::planned_step::PlannedStep;
use crate::storage_layout::{SlotContributor, SlotPosition};

/// Everything a statement's text depends on, and nothing else: a read's
/// lock is resolved before its shape exists.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum StatementShape {
    Read {
        entity: EntityId,
        filter: Filter,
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

/// Which rows a read selects.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Filter {
    All,
    /// The rows whose member equals one bound value.
    Equals(MemberPosition),
    /// The rows whose member equals one of a bound array's values.
    In(MemberPosition),
}

/// What one placeholder of a write binds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Bound {
    /// The value the step's rows hold for the member, which is the same in
    /// each.
    Member(MemberPosition),
    /// The value each of the step's rows holds for the member, in the step's
    /// order, as one array.
    Each(MemberPosition),
    /// The version the step's gate compares.
    Gate,
}

/// A shape's text, the cell of each member of the entity a read returns, and
/// what each placeholder of a write binds.
#[derive(Debug)]
pub(crate) struct StatementTemplate {
    sql: Arc<str>,
    /// Each member's cell, in member order: the member's slot taken through
    /// the inverse of the select list, which projects slots in its own order.
    member_cells: Box<[usize]>,
    /// What each of a write's placeholders binds, in order; a read binds its
    /// plan's operand.
    bound: Box<[Bound]>,
}

impl StatementTemplate {
    pub(crate) fn bound(&self) -> &[Bound] {
        &self.bound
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

const ALIAS: &str = "t0";

/// The statement of `shape`, against its entity's resolved table.
fn render(
    shape: &StatementShape,
    model: &DomainModel,
    binding: &ResolvedBinding,
) -> StatementTemplate {
    match shape {
        &StatementShape::Read {
            entity,
            filter,
            lock,
        } => render_read(model.entity_by_id(entity), filter, lock, binding),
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

/// A read selects every column of the entity's layout, in table order.
fn render_read(
    entity: EntityMetadata<'_>,
    filter: Filter,
    lock: ReadLock,
    binding: &ResolvedBinding,
) -> StatementTemplate {
    let dialect = binding.dialect();
    let layout = entity.layout();
    let columns = layout.map_or(&[][..], |layout| layout.columns());
    let column =
        |slot: SlotPosition| format!("{ALIAS}.{}", dialect.quote(columns[slot.index()].column()));
    let projection: Box<[SlotPosition]> = (0..columns.len()).map(SlotPosition::new).collect();
    let mut sql = format!(
        "select {} from {} {ALIAS}",
        projection
            .iter()
            .map(|&slot| column(slot))
            .collect::<Vec<_>>()
            .join(", "),
        binding
            .table(entity)
            .map_or("", |table| table.sql_reference()),
    );
    let compared = |member| {
        layout
            .and_then(|layout| layout.slot_of(member))
            .map_or_else(String::new, column)
    };
    match filter {
        Filter::All => {}
        Filter::Equals(member) => {
            let _ = write!(sql, " where {} = ?", compared(member));
        }
        Filter::In(member) => {
            let _ = write!(
                sql,
                " where {} = any({})",
                compared(member),
                dialect.array_parameter(entity.member(member).neutral_type())
            );
        }
    }
    if lock == ReadLock::Shared {
        let _ = write!(sql, " for share of {ALIAS}");
    }
    let mut cells = vec![None; columns.len()];
    projection
        .iter()
        .enumerate()
        .for_each(|(cell, slot)| cells[slot.index()] = Some(cell));
    let member_cells = entity
        .attributes()
        .enumerate()
        .map(|(position, _)| {
            let slot = layout.and_then(|layout| layout.slot_of(MemberPosition::new(position)));
            let cell = slot.and_then(|slot| cells[slot.index()]);
            cell.unwrap_or_else(|| unreachable!())
        })
        .collect();
    StatementTemplate {
        sql: sql.into(),
        member_cells,
        bound: Box::default(),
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
        bound: bound.into(),
    }
}
