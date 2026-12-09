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

/// A shape's text, and the slots of the entity's layout its cells hold.
#[derive(Debug)]
pub(crate) struct StatementTemplate {
    sql: Arc<str>,
    /// Each slot's cell: the inverse of the select list, which projects the
    /// slots it names in its own order.
    cells: Box<[Option<usize>]>,
}

impl StatementTemplate {
    pub(crate) fn sql(&self) -> &Arc<str> {
        &self.sql
    }

    /// The cell that holds `slot`, if the statement returns it.
    pub(crate) fn cell_of(&self, slot: SlotPosition) -> Option<usize> {
        self.cells.get(slot.index()).copied().flatten()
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
    let columns = entity.layout().map_or(&[][..], |layout| layout.columns());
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
        let slot = entity.layout().and_then(|layout| layout.slot_of(member));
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
    StatementTemplate {
        sql: sql.into(),
        cells: cells.into_boxed_slice(),
    }
}
