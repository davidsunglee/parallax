//! SQL: the one renderer of every statement's text from its shape and the
//! model, and the bounded cache that renders each shape once per root.

use std::fmt::Write as _;
use std::num::NonZeroUsize;
use std::sync::Arc;

use crate::cache::LruCache;
use crate::concurrency::ReadLock;
use crate::database_binding::ResolvedBinding;
use crate::model::{DomainModel, EntityId, MemberPosition};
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
}

/// Which rows a read selects.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Filter {
    All,
    /// The rows whose member equals one bound value.
    Equals(MemberPosition),
}

/// A shape's text, and the cell of each member of the entity it reads.
#[derive(Debug)]
pub(crate) struct StatementTemplate {
    sql: Arc<str>,
    /// Each member's cell, in member order: the member's slot taken through
    /// the inverse of the select list, which projects slots in its own order.
    member_cells: Box<[usize]>,
}

impl StatementTemplate {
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

/// The statement of `shape`. A read selects every column of the entity's
/// layout, in table order, from its resolved table.
fn render(
    shape: &StatementShape,
    model: &DomainModel,
    binding: &ResolvedBinding,
) -> StatementTemplate {
    let StatementShape::Read {
        entity,
        filter,
        lock,
    } = *shape;
    let entity = model.entity_by_id(entity);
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
    }
}
