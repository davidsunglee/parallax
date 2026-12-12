//! SQL: the one renderer of every statement's text from its shape and the
//! model, and the bounded cache that renders each shape once per root.

mod placeholder;
mod read;
mod text;
mod write;

use std::num::NonZeroUsize;
use std::sync::Arc;

use crate::cache::LruCache;
use crate::database_binding::ResolvedBinding;
use crate::model::{DomainModel, EntityId, MemberPosition};
use crate::object_query::MemberSortKey;
use crate::planned_step::{ChangeKind, PlannedStep};
use crate::predicate::JoinedPredicate;
use crate::read_planning::{ReadPlan, TreePositionFetch};
pub(crate) use crate::storage_layout::MappedConcrete;
use crate::value::{MemberMask, Value};
pub(crate) use placeholder::{
    InputSupplier, Placeholder, ReadInput, ReadInputs, WriteInput, binds,
};
use read::{Clauses, render_read};
use write::{Write, render_grouped, render_write};

/// Everything a statement's text depends on, and nothing else: a read's
/// lock is resolved before its shape exists.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum StatementShape {
    Read {
        entity: EntityId,
        predicate: JoinedPredicate,
        /// The member an included position's rows are matched on against
        /// its parent's keys.
        parent_keys: Option<MemberPosition>,
        sort_keys: Arc<[MemberSortKey]>,
        window: Window,
        lock: ReadLock,
    },
    /// Opens rows holding their keys and these members.
    Insert {
        entity: EntityId,
        stated: MemberMask,
        rows: Rows,
    },
    /// Assigns these members of the rows it addresses.
    Update {
        entity: EntityId,
        stated: MemberMask,
        address: Address,
    },
    /// Removes the rows it addresses.
    Delete { entity: EntityId, address: Address },
    /// Applies like keyed effects with one source row each, joined to the
    /// rows they address on the whole key and, where they gate, on the
    /// version member: an update assigning these members, or a deletion
    /// where it assigns none. It answers the source row of each row it
    /// changed or removed.
    GroupedEffect {
        entity: EntityId,
        assigned: Option<MemberMask>,
        gate: Option<MemberPosition>,
    },
}

/// The lock a read takes on the rows it selects.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum ReadLock {
    None,
    /// A shared row lock, held until the transaction ends.
    Shared,
}

/// Which of the rows a read selects its statement returns.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum Window {
    /// Every one.
    Whole,
    /// The first ones, up to a cap it binds.
    Limit,
    /// Those past an offset, up to a count, binding the count and then the
    /// offset.
    LimitOffset,
    /// A stream page: up to a count, each row with the coordinate its
    /// ordering evaluated, and after the first page only those past a
    /// coordinate whose carriers are null where `seek` says.
    Stream { seek: Option<Box<[bool]>> },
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
    /// The shape of `plan`'s root statement, taking the lock `lock`.
    pub(crate) fn read(plan: &ReadPlan, lock: ReadLock) -> Self {
        let window = if plan.streamed_delivery() {
            Window::Stream {
                seek: plan.continuation().map(|after| {
                    after
                        .coordinate
                        .iter()
                        .map(|carrier| *carrier == Value::Null)
                        .collect()
                }),
            }
        } else if plan.paged_delivery() {
            Window::LimitOffset
        } else if plan.limited() {
            Window::Limit
        } else {
            Window::Whole
        };
        Self::fetch(plan.includes().entity(0), plan.root_fetch(), window, lock)
    }

    /// The shape of the statement taking `fetch` over `entity`, returning
    /// `window` of its rows and taking the lock `lock`.
    pub(crate) fn fetch(
        entity: EntityId,
        fetch: &TreePositionFetch,
        window: Window,
        lock: ReadLock,
    ) -> Self {
        Self::Read {
            entity,
            predicate: fetch.predicate.clone(),
            parent_keys: fetch.parent_keys,
            sort_keys: Arc::clone(&fetch.sort_keys),
            window,
            lock,
        }
    }

    /// The shape of the statement submitting `steps`, adjacent steps of one
    /// entity and one shape: a lone step's statement, a multi-row insert, a
    /// statement over the keys of a `membership`, or a grouped effect.
    pub(crate) fn of(steps: &[PlannedStep], membership: bool) -> Self {
        let first = steps.first().unwrap_or_else(|| unreachable!());
        let (entity, shape) = (first.entity(), first.shape());
        let lone = steps.len() == 1;
        let address = if lone {
            Address::Key { gate: shape.gate }
        } else {
            Address::Keys
        };
        match shape.change {
            ChangeKind::Insert => Self::Insert {
                entity,
                stated: shape.stated.clone(),
                rows: if lone { Rows::One } else { Rows::Many },
            },
            ChangeKind::Update | ChangeKind::Delete if !lone && !membership => {
                Self::GroupedEffect {
                    entity,
                    assigned: (shape.change == ChangeKind::Update).then(|| shape.stated.clone()),
                    gate: shape.gate,
                }
            }
            ChangeKind::Update => Self::Update {
                entity,
                stated: shape.stated.clone(),
                address,
            },
            ChangeKind::Delete => Self::Delete { entity, address },
        }
    }

    /// Whether the statement answers the source row of each row it changed
    /// or removed, in place of a count.
    pub(crate) fn returns_ordinals(&self) -> bool {
        matches!(self, Self::GroupedEffect { .. })
    }
}

/// A shape's text, the concretes a read's rows may be with the cell of each
/// of their members, the cell telling a row's concrete where they are
/// several, the cell of each sort-key value a stream page captures, and
/// what each of its placeholders binds, in text order.
#[derive(Debug)]
pub(crate) struct StatementTemplate {
    sql: Arc<str>,
    /// Each concrete a read's rows may be, in canonical order, with each of
    /// its members' cells; none for a write.
    concretes: Box<[MappedConcrete]>,
    /// The cell naming each row's concrete; none where every row is the one
    /// concrete a read selects, and for a write.
    variant_cell: Option<VariantCell>,
    /// The cell capturing each Continuation Order term's sort-key value, in
    /// term order; none but a stream page's.
    capture_cells: Box<[usize]>,
    /// A read's placeholders; none for a write.
    read_placeholders: Box<[Placeholder<ReadInput>]>,
    /// A write's placeholders; none for a read.
    write_placeholders: Box<[Placeholder<WriteInput>]>,
}

/// A result cell whose value names a row's concrete, and the value naming
/// each concrete a read selects, in the order its template lists them.
#[derive(Debug)]
pub(crate) struct VariantCell {
    pub(crate) cell: usize,
    names: Box<[Value]>,
}

impl VariantCell {
    /// The index among its template's concretes of the one `name` names;
    /// none where it names none of them.
    pub(crate) fn concrete(&self, name: &Value) -> Option<usize> {
        self.names.iter().position(|named| named == name)
    }
}

impl StatementTemplate {
    pub(crate) fn sql(&self) -> &Arc<str> {
        &self.sql
    }

    pub(crate) fn concretes(&self) -> &[MappedConcrete] {
        &self.concretes
    }

    pub(crate) fn variant_cell(&self) -> Option<&VariantCell> {
        self.variant_cell.as_ref()
    }

    pub(crate) fn capture_cells(&self) -> &[usize] {
        &self.capture_cells
    }

    pub(crate) fn read_placeholders(&self) -> &[Placeholder<ReadInput>] {
        &self.read_placeholders
    }

    pub(crate) fn write_placeholders(&self) -> &[Placeholder<WriteInput>] {
        &self.write_placeholders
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

/// The statement of `shape`, against its entity's resolved table.
fn render(
    shape: &StatementShape,
    model: &DomainModel,
    binding: &ResolvedBinding,
) -> StatementTemplate {
    match shape {
        StatementShape::Read {
            entity,
            predicate,
            parent_keys,
            sort_keys,
            window,
            lock,
        } => render_read(
            model,
            model.entity_by_id(*entity),
            Clauses {
                predicate,
                parent_keys: *parent_keys,
                sort_keys,
                window,
                lock: *lock,
            },
            binding,
        ),
        StatementShape::Insert {
            entity,
            stated,
            rows,
        } => render_write(
            Write::Insert(stated, *rows),
            model,
            model.entity_by_id(*entity),
            binding,
        ),
        StatementShape::Update {
            entity,
            stated,
            address,
        } => render_write(
            Write::Update(stated, *address),
            model,
            model.entity_by_id(*entity),
            binding,
        ),
        StatementShape::Delete { entity, address } => render_write(
            Write::Delete(*address),
            model,
            model.entity_by_id(*entity),
            binding,
        ),
        StatementShape::GroupedEffect {
            entity,
            assigned,
            gate,
        } => render_grouped(
            model,
            model.entity_by_id(*entity),
            binding,
            assigned.as_ref(),
            *gate,
        ),
    }
}

#[cfg(test)]
mod tests;
