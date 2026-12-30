//! SQL: the one renderer of every statement's text from its shape and the
//! model, and the bounded cache that renders each shape once per root.

mod placeholder;
mod predicate;
mod read;
mod temporal;
mod text;
mod write;

use std::num::NonZeroUsize;
use std::sync::Arc;

use crate::cache::LruCache;
use crate::database_binding::ResolvedBinding;
use crate::model::{DomainModel, EntityId, FieldPosition};
use crate::planned_step::{PlannedStep, StepKind};
use crate::read_planning::{ReadPlan, TreePositionFetch};
use crate::row::{FetchedCell, FieldSet};
pub(crate) use crate::storage_layout::MappedConcrete;
use crate::value::Value;
pub(crate) use placeholder::{
    InputSupplier, Placeholder, ReadInput, ReadInputs, WindowBound, WriteInput, binds,
};
use read::{Clauses, render_read};
use write::{render_grouped, render_write};

/// Everything a statement's text depends on, and nothing else: a read's
/// lock is resolved before its shape exists.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[expect(
    clippy::large_enum_variant,
    reason = "each read's statement builds one, and a boxed fetch would allocate for it"
)]
pub(crate) enum StatementShape {
    /// Takes `fetch`, returning `window` of its rows.
    Read {
        fetch: TreePositionFetch,
        window: Window,
        lock: ReadLock,
    },
    /// Makes `write` on rows of `entity`, and answers how many it wrote.
    Write { entity: EntityId, write: WriteShape },
    /// Applies like keyed effects with one source row each, joined to the
    /// rows they address on the whole key, on a milestone's axis ends where
    /// they address `milestone`s, and where they gate, on the gate field:
    /// an update making these assignments, or a deletion where it makes
    /// none. It answers the source row of each row it changed or removed.
    GroupedEffect {
        entity: EntityId,
        assigned: Option<Assigned>,
        gate: Option<FieldPosition>,
        milestone: bool,
    },
}

/// What a write does to its entity's rows: those it opens or addresses, and
/// the fields it states of them.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum WriteShape {
    /// Opens rows holding their keys and the `stated` fields: one row where
    /// `form` binds values, and any number where it binds arrays.
    Insert { stated: FieldSet, form: BindForm },
    /// Assigns fields of the rows it addresses.
    Update {
        assigned: Assigned,
        address: Address,
    },
    /// Removes the rows it addresses.
    Delete { address: Address },
}

/// How a write binds each column's values: one value, or an array of each
/// step's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum BindForm {
    Scalar,
    Array,
}

/// What an update assigns: each of these fields a value, or each its own
/// stored value, as a guard proves its row without changing it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum Assigned {
    Values(FieldSet),
    Itself(FieldSet),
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

/// The rows an update or a delete addresses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Address {
    /// The row a key addresses, where the version field a gate names holds
    /// the version the write starts from.
    Key { gate: Option<FieldPosition> },
    /// The milestone a key and its end on each As-Of Axis address, where
    /// the Transaction-Time start field a gate names holds the start the
    /// write observed.
    Milestone { gate: Option<FieldPosition> },
    /// The rows a set of keys addresses, bound as an array of the key
    /// column's values: formation accepts an entity of one key field.
    Keys,
}

impl StatementShape {
    /// The shape of `plan`'s root statement, taking the lock `lock`.
    pub(crate) fn read(plan: &ReadPlan, lock: ReadLock) -> Self {
        let window = if plan.streamed_delivery() {
            Window::Stream {
                seek: plan
                    .continuation()
                    .map(|after| after.coordinate.iter().map(FetchedCell::is_null).collect()),
            }
        } else if plan.paged_delivery() {
            Window::LimitOffset
        } else if plan.limited() {
            Window::Limit
        } else {
            Window::Whole
        };
        Self::fetch(plan.root_fetch(), window, lock)
    }

    /// The shape of the statement taking `fetch`, returning `window` of its
    /// rows and taking the lock `lock`.
    pub(crate) fn fetch(fetch: &TreePositionFetch, window: Window, lock: ReadLock) -> Self {
        Self::Read {
            fetch: fetch.clone(),
            window,
            lock,
        }
    }

    /// The shape of the statement submitting `steps`, adjacent steps of one
    /// entity and one shape: a lone step's statement, a multi-row insert, a
    /// statement over the keys of a `collapsed` unit, or a grouped effect.
    pub(crate) fn of(steps: &[PlannedStep], collapsed: bool) -> Self {
        let first = steps.first().unwrap_or_else(|| unreachable!());
        let (entity, shape) = (first.entity(), first.shape());
        let lone = steps.len() == 1;
        let milestone = shape.kind.addresses_milestone();
        let address = match (lone, milestone) {
            (true, false) => Address::Key { gate: shape.gate },
            (true, true) => Address::Milestone { gate: shape.gate },
            (false, _) => Address::Keys,
        };
        let assigned = || match shape.kind {
            StepKind::TemporalGuard => Assigned::Itself(shape.stated.clone()),
            _ => Assigned::Values(shape.stated.clone()),
        };
        match shape.kind {
            StepKind::Insert => Self::Write {
                entity,
                write: WriteShape::Insert {
                    stated: shape.stated.clone(),
                    form: if lone {
                        BindForm::Scalar
                    } else {
                        BindForm::Array
                    },
                },
            },
            kind if !lone && !collapsed => Self::GroupedEffect {
                entity,
                assigned: (!kind.removes()).then(assigned),
                gate: shape.gate,
                milestone,
            },
            kind if kind.removes() => Self::Write {
                entity,
                write: WriteShape::Delete { address },
            },
            _ => Self::Write {
                entity,
                write: WriteShape::Update {
                    assigned: assigned(),
                    address,
                },
            },
        }
    }

    /// Whether the statement answers the source row of each row it changed
    /// or removed, in place of a count.
    pub(crate) fn returns_ordinals(&self) -> bool {
        matches!(self, Self::GroupedEffect { .. })
    }
}

/// A shape's text, the concretes a read's rows may be with the cell of each
/// of their fields, the cell telling a row's concrete where they are
/// several, the cell of each sort-key value a stream page captures, and
/// what each of its placeholders binds, in text order.
#[derive(Debug)]
pub(crate) struct StatementTemplate {
    sql: Arc<str>,
    /// Each concrete a read's rows may be, in canonical order, with each of
    /// its fields' cells; none for a write.
    concretes: Box<[MappedConcrete]>,
    /// The cell naming each row's concrete, its tag or a union branch's
    /// variant spelling; none where every row is the one concrete a read
    /// selects, and for a write.
    variant_cell: Option<usize>,
    /// The cell capturing each Continuation Order term's sort-key value, in
    /// term order; none but a stream page's.
    capture_cells: Box<[usize]>,
    /// A read's placeholders; none for a write.
    read_placeholders: Box<[Placeholder<ReadInput>]>,
    /// A write's placeholders; none for a read.
    write_placeholders: Box<[Placeholder<WriteInput>]>,
}

impl StatementTemplate {
    pub(crate) fn sql(&self) -> &Arc<str> {
        &self.sql
    }

    pub(crate) fn concretes(&self) -> &[MappedConcrete] {
        &self.concretes
    }

    pub(crate) fn variant_cell(&self) -> Option<usize> {
        self.variant_cell
    }

    /// The index among the template's concretes of the one its variant
    /// cell names `name`, its tag or its variant spelling; none where it
    /// names none of theirs.
    pub(crate) fn concrete_named(&self, model: &DomainModel, name: &Value) -> Option<usize> {
        self.concretes.iter().position(|concrete| {
            let placement = model.entity_by_id(concrete.entity).placement();
            placement.is_some_and(|placement| placement.named(name))
        })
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
            fetch,
            window,
            lock,
        } => render_read(
            model,
            &fetch.selection,
            Clauses {
                predicate: &fetch.predicate,
                parent_keys: fetch.parent_keys,
                sort_keys: &fetch.sort_keys,
                temporal: &fetch.temporal,
                window,
                lock: *lock,
            },
            binding,
        ),
        StatementShape::Write { entity, write } => {
            render_write(write, model, model.entity_by_id(*entity), binding)
        }
        StatementShape::GroupedEffect {
            entity,
            assigned,
            gate,
            milestone,
        } => render_grouped(
            model,
            model.entity_by_id(*entity),
            binding,
            assigned.as_ref(),
            (*gate, *milestone),
        ),
    }
}

#[cfg(test)]
mod tests;
