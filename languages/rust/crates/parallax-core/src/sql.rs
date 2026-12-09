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
use crate::storage_layout::SlotPosition;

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
    /// Assigns these members of the row a key addresses.
    Update {
        entity: EntityId,
        assigned: Box<[MemberPosition]>,
    },
    /// Removes the row a key addresses.
    Delete { entity: EntityId },
}

impl StatementShape {
    /// The shape of the statement `step` runs as.
    pub(crate) fn of(step: &PlannedStep, entity: EntityMetadata<'_>) -> Self {
        let entity_id = entity.id();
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
            },
            PlannedStep::Delete { .. } => Self::Delete { entity: entity_id },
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

/// A shape's text, the cell of each member of the entity a read returns, and
/// the slot each placeholder of a write takes its row's value from.
#[derive(Debug)]
pub(crate) struct StatementTemplate {
    sql: Arc<str>,
    /// Each member's cell, in member order: the member's slot taken through
    /// the inverse of the select list, which projects slots in its own order.
    member_cells: Box<[usize]>,
    /// The member each of a write's placeholders binds, in order; a read
    /// binds its plan's operand.
    bound: Box<[MemberPosition]>,
}

impl StatementTemplate {
    pub(crate) fn bound(&self) -> &[MemberPosition] {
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
        StatementShape::Update { entity, assigned } => render_write(
            Write::Update(assigned),
            model.entity_by_id(*entity),
            binding,
        ),
        StatementShape::Delete { entity } => {
            render_write(Write::Delete, model.entity_by_id(*entity), binding)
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

/// The kind of write a statement makes, and the members it writes.
#[derive(Clone, Copy)]
enum Write<'s> {
    Insert(&'s [MemberPosition]),
    Update(&'s [MemberPosition]),
    Delete,
}

/// A write names its columns unqualified, in table order: an insert's
/// present columns, an update's assigned ones, and the key columns that
/// address a row.
fn render_write(
    write: Write<'_>,
    entity: EntityMetadata<'_>,
    binding: &ResolvedBinding,
) -> StatementTemplate {
    let dialect = binding.dialect();
    let layout = entity.layout();
    let columns = layout.map_or(&[][..], |layout| layout.columns());
    let in_table_order = |members: &mut dyn Iterator<Item = MemberPosition>| {
        let mut placed: Vec<_> = members
            .filter_map(|member| {
                let slot = layout.and_then(|layout| layout.slot_of(member))?;
                Some((slot.index(), member))
            })
            .collect();
        placed.sort_unstable_by_key(|(slot, _)| *slot);
        placed
            .into_iter()
            .map(|(slot, member)| (dialect.quote(columns[slot].column()), member))
            .collect::<Vec<_>>()
    };
    let keys = in_table_order(&mut entity.key_members());
    let pairs = |columns: &[(std::borrow::Cow<'_, str>, MemberPosition)], separator| {
        columns
            .iter()
            .map(|(column, _)| format!("{column} = ?"))
            .collect::<Vec<_>>()
            .join(separator)
    };
    let table = binding
        .table(entity)
        .map_or("", |table| table.sql_reference());
    let (sql, bound) = match write {
        Write::Insert(present) => {
            let written = in_table_order(&mut present.iter().copied());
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
        Write::Update(assigned) => {
            let written = in_table_order(&mut assigned.iter().copied());
            let sql = format!(
                "update {table} set {} where {}",
                pairs(&written, ", "),
                pairs(&keys, " and ")
            );
            (sql, written.into_iter().chain(keys).collect())
        }
        Write::Delete => (
            format!("delete from {table} where {}", pairs(&keys, " and ")),
            keys,
        ),
    };
    StatementTemplate {
        sql: sql.into(),
        member_cells: Box::default(),
        bound: bound.into_iter().map(|(_, member)| member).collect(),
    }
}
