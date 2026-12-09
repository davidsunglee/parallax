//! SQL: the one renderer of every statement's text from its shape and the
//! model, and the bounded cache that renders each shape once per root.

use std::fmt::Write as _;
use std::num::NonZeroUsize;
use std::sync::Arc;

use crate::cache::LruCache;
use crate::concurrency::ReadLock;
use crate::database_binding::ResolvedBinding;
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
    /// Opens a row holding these members.
    Insert {
        entity: EntityId,
        present: Box<[MemberPosition]>,
    },
    /// Assigns these members of the row a key addresses, where the version
    /// member a gate names holds the version the write observed.
    Update {
        entity: EntityId,
        assigned: Box<[MemberPosition]>,
        gate: Option<MemberPosition>,
    },
    /// Removes the row a key addresses, gated as an update is.
    Delete {
        entity: EntityId,
        gate: Option<MemberPosition>,
    },
}

impl StatementShape {
    /// The shape of the statement `step` runs as.
    pub(crate) fn of(step: &PlannedStep, entity: EntityMetadata<'_>) -> Self {
        let entity_id = entity.id();
        let gate = step.gate(entity).map(|(version, _)| version);
        match step {
            PlannedStep::Insert { .. } => Self::Insert {
                entity: entity_id,
                present: step.members(),
            },
            PlannedStep::Update { .. } => Self::Update {
                entity: entity_id,
                assigned: step
                    .members()
                    .iter()
                    .copied()
                    .filter(|member| !entity.member(*member).is_primary_key())
                    .collect(),
                gate,
            },
            PlannedStep::Delete { .. } => Self::Delete {
                entity: entity_id,
                gate,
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
}

/// What one placeholder of a write binds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Bound {
    /// The value the step's row holds for the member.
    Member(MemberPosition),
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
        StatementShape::Insert { entity, present } => {
            render_write(Write::Insert(present), model.entity_by_id(*entity), binding)
        }
        StatementShape::Update {
            entity,
            assigned,
            gate,
        } => render_write(
            Write::Update(assigned, *gate),
            model.entity_by_id(*entity),
            binding,
        ),
        StatementShape::Delete { entity, gate } => {
            render_write(Write::Delete(*gate), model.entity_by_id(*entity), binding)
        }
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
    if let Filter::Equals(member) = filter {
        let slot = layout.and_then(|layout| layout.slot_of(member));
        let _ = write!(sql, " where {} = ?", slot.map_or_else(String::new, column));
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

/// The kind of write a statement makes, the members it writes, and the
/// version member its gate compares.
#[derive(Clone, Copy)]
enum Write<'s> {
    Insert(&'s [MemberPosition]),
    Update(&'s [MemberPosition], Option<MemberPosition>),
    Delete(Option<MemberPosition>),
}

/// A write names its columns unqualified, in table order: an insert's
/// present columns, an update's assigned ones, and the key columns that
/// address a row, followed by a gated write's version column.
fn render_write(
    write: Write<'_>,
    entity: EntityMetadata<'_>,
    binding: &ResolvedBinding,
) -> StatementTemplate {
    let dialect = binding.dialect();
    let columns = entity.layout().map_or(&[][..], |layout| layout.columns());
    let in_table_order = |written: &dyn Fn(MemberPosition) -> bool| {
        columns
            .iter()
            .filter_map(|slot| match *slot.contributor() {
                SlotContributor::Attribute(member) if written(member) => {
                    Some((dialect.quote(slot.column()), Bound::Member(member)))
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let keys = in_table_order(&|member| entity.member(member).is_primary_key());
    let pairs = |columns: &[(std::borrow::Cow<'_, str>, Bound)], separator| {
        columns
            .iter()
            .map(|(column, _)| format!("{column} = ?"))
            .collect::<Vec<_>>()
            .join(separator)
    };
    let address = |gate: Option<MemberPosition>| {
        keys.iter()
            .cloned()
            .chain(gate.into_iter().flat_map(|version| {
                in_table_order(&|member| member == version)
                    .into_iter()
                    .map(|(column, _)| (column, Bound::Gate))
            }))
            .collect::<Vec<_>>()
    };
    let table = binding
        .table(entity)
        .map_or("", |table| table.sql_reference());
    let (sql, bound) = match write {
        Write::Insert(present) => {
            let written = in_table_order(&|member| present.contains(&member));
            let sql = format!(
                "insert into {table}({}) values ({})",
                written
                    .iter()
                    .map(|(column, _)| column.as_ref())
                    .collect::<Vec<_>>()
                    .join(", "),
                vec!["?"; written.len()].join(", "),
            );
            (sql, written)
        }
        Write::Update(assigned, gate) => {
            let written = in_table_order(&|member| assigned.contains(&member));
            let address = address(gate);
            let sql = format!(
                "update {table} set {} where {}",
                pairs(&written, ", "),
                pairs(&address, " and ")
            );
            (sql, written.into_iter().chain(address).collect())
        }
        Write::Delete(gate) => {
            let address = address(gate);
            (
                format!("delete from {table} where {}", pairs(&address, " and ")),
                address,
            )
        }
    };
    StatementTemplate {
        sql: sql.into(),
        member_cells: Box::default(),
        bound: bound.into_iter().map(|(_, bound)| bound).collect(),
    }
}
