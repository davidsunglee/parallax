//! A read of a family's shared table whose root row reads a key of the
//! shared document that some concrete of the family does not declare. A
//! sibling may store its own value under the same key, so the read renders
//! one branch per concrete it selects, each reading only that concrete's
//! rows, and a narrowing decided by the branch's concrete.

use std::borrow::Cow;
use std::fmt::Write as _;

use super::{CandidateRelation, Clauses, Continued, SelectList, conditions, render_join_back};
use crate::database_binding::ResolvedBinding;
use crate::model::{DomainModel, EntityId, EntityMetadata, FieldMetadata, FieldPosition};
use crate::predicate::{Place, PredicateShape, Reach, Source};
use crate::sql::text::{Alias, Row, Text, tag_guard};
use crate::sql::{Placeholder, ReadInput, ReadLock, Window};

/// Whether a read of `entity` partitions its rows by concrete: it reads a
/// family's shared table, and its root row's own operations or its sort
/// keys read a field the shared document holds whose declaring entity
/// lacks some concrete of the family.
pub(super) fn partitioned(entity: EntityMetadata<'_>, clauses: &Clauses<'_>) -> bool {
    let Some(placement) = entity
        .placement()
        .filter(crate::inheritance::Placement::table_per_hierarchy)
    else {
        return false;
    };
    let family: Vec<EntityId> = placement.root().concretes().map(|c| c.id()).collect();
    let mut fields = Vec::new();
    root_fields(&clauses.predicate.predicate, &mut fields);
    fields.extend(
        clauses
            .sort_keys
            .iter()
            .map(|term| (term.entity, term.field)),
    );
    fields.into_iter().any(|(owner, field)| {
        let owner = entity.entity_by_id(owner);
        shared(owner, field) && {
            let declaring = entity.entity_by_id(declaring(owner, field));
            !family
                .iter()
                .all(|concrete| declaring.concretes().any(|own| own.id() == *concrete))
        }
    })
}

/// The fields of the root row `shape` reads at that row itself, each by
/// the entity indexing it: a navigation's or a quantified relationship's
/// reads are another row's.
fn root_fields(shape: &PredicateShape, fields: &mut Vec<(EntityId, FieldPosition)>) {
    let mut place = |place: &Place| {
        if let Source::Field(field) = &place.source
            && field.reach == Reach::Row
        {
            fields.push((field.owner, field.position));
        }
    };
    match shape {
        PredicateShape::And(operands) | PredicateShape::Or(operands) => operands
            .iter()
            .for_each(|operand| root_fields(operand, fields)),
        PredicateShape::Not(operand)
        | PredicateShape::Group(operand)
        | PredicateShape::Narrow { operand, .. } => root_fields(operand, fields),
        PredicateShape::Compare(_, subject)
        | PredicateShape::Between(subject)
        | PredicateShape::NullCheck { subject, .. }
        | PredicateShape::Match { subject, .. }
        | PredicateShape::Membership { subject, .. }
        | PredicateShape::EmptyMembership { subject, .. } => place(&subject.place),
        PredicateShape::Elements { collection, .. } => place(collection),
        PredicateShape::Occupied {
            place: occupied, ..
        } => place(occupied),
        PredicateShape::Constant(_)
        | PredicateShape::Quantified { .. }
        | PredicateShape::Presence { .. }
        | PredicateShape::TargetNarrow { .. }
        | PredicateShape::OwnerResult { .. } => {}
    }
}

/// Whether a family's shared document holds `field` of `owner`'s fields.
fn shared(owner: EntityMetadata<'_>, field: FieldPosition) -> bool {
    owner
        .concretes()
        .filter_map(|concrete| concrete.mapping())
        .any(|mapping| mapping.resident(field).is_some())
}

/// The entity declaring `field` of `owner`'s fields.
fn declaring(owner: EntityMetadata<'_>, field: FieldPosition) -> EntityId {
    match owner.field_at(field) {
        FieldMetadata::Attribute(attribute) => attribute.id().entity,
        FieldMetadata::ValueObject(value_object) => value_object.id().entity,
    }
}

/// What a wrapped union's enclosing select projects.
#[derive(Clone, Copy)]
enum Outer {
    /// Every cell, and a stream page's captures.
    Rows,
    /// The key cells alone, for a locking select to join back to.
    Identity,
}

/// The statement of a partitioned read of `entity`'s `concretes`. An
/// unordered, uncapped, unlocked read is the bare `union all` of its
/// branches, each restarting its aliases at `t0`. Otherwise an enclosing
/// select `u` orders, seeks and caps the union. A locking read joins the
/// key cells of the branches' rows back to the table and locks the rows it
/// joins, and a locking page joins the keys of the page its unlocked union
/// selects, as a locking page of one table does. A partitioned seek takes
/// no range over its leading column: a union's rows have no index to seek.
pub(super) fn render_partitioned<'m>(
    model: &'m DomainModel,
    (entity, concretes): (EntityMetadata<'m>, &[EntityId]),
    clauses: Clauses<'_>,
    binding: &'m ResolvedBinding,
    select: &SelectList<'_, 'm>,
) -> (String, Vec<Placeholder<ReadInput>>) {
    let unlocked = Clauses {
        lock: ReadLock::None,
        ..clauses
    };
    let read = Partitions {
        model,
        entity,
        concretes,
        binding,
    };
    match (clauses.window, clauses.lock) {
        (Window::LimitOffset, ReadLock::Shared) => {
            let (window, placeholders) = read.wrapped(unlocked, select, Outer::Identity);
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
        (_, ReadLock::Shared) => read.locked(clauses, select),
        (Window::Whole, ReadLock::None) if clauses.sort_keys.is_empty() => {
            let branches: Vec<_> = read.branches(unlocked, select).collect();
            let union = branches
                .iter()
                .map(|(sql, _)| sql.as_str())
                .collect::<Vec<_>>()
                .join(" union all ");
            let placeholders = branches.into_iter().flat_map(|(_, binds)| binds).collect();
            (union, placeholders)
        }
        (_, ReadLock::None) => read.wrapped(clauses, select, Outer::Rows),
    }
}

/// A partitioned read: the entity it reads, and the concretes it selects,
/// one branch each in canonical order.
struct Partitions<'s, 'm> {
    model: &'m DomainModel,
    entity: EntityMetadata<'m>,
    concretes: &'s [EntityId],
    binding: &'m ResolvedBinding,
}

impl<'m> Partitions<'_, 'm> {
    /// Each branch written in a text of its own, and its placeholders.
    fn branches<'a>(
        &'a self,
        clauses: Clauses<'a>,
        select: &'a SelectList<'_, 'm>,
    ) -> impl Iterator<Item = (String, Vec<Placeholder<ReadInput>>)> + 'a {
        self.concretes
            .iter()
            .enumerate()
            .map(move |(index, &concrete)| {
                let text = Text::new(self.model, self.binding).reading_at(*clauses.temporal);
                let sql = self.branch(&text, (index, concrete), &clauses, Some(select));
                text.finish(&sql)
            })
    }

    /// The branch reading `concrete`'s rows, the `index`th: a derived table
    /// `pN` of the table's rows carrying its tag, fenced so the planner
    /// tests the tag before any document key, and the read's condition over
    /// it, projecting the select list's cells, or the key cells where it
    /// has none.
    fn branch(
        &self,
        text: &Text<'m>,
        (index, concrete): (usize, EntityId),
        clauses: &Clauses<'_>,
        select: Option<&SelectList<'_, 'm>>,
    ) -> String {
        let concrete = self.entity.entity_by_id(concrete);
        let row = Row {
            alias: Alias::Partition(index + 1),
            entity: concrete,
        };
        let cells = select.map_or_else(
            || SelectList::identity(text, row),
            |select| select.branch(text, row, 0, &[]),
        );
        let table = text.row(concrete);
        let tagged = tag_guard(self.entity, &[concrete.id()], true)
            .map_or_else(String::new, |guard| {
                format!(" where {}", text.tag_test(table, &guard))
            });
        let fence = self.binding.dialect().optimizer_fence();
        let partition = format!("(select * from {}{tagged} {fence})", text.source(table));
        let mut sql = format!("select {cells} from {}", row.alias.introducing(&partition));
        let (joins, rows) = text.joins(clauses.predicate, row);
        sql.push_str(&joins);
        let conditions = conditions(text, (row, &rows), clauses, None, Continued::Start);
        if !conditions.is_empty() {
            let _ = write!(sql, " where {}", conditions.join(" and "));
        }
        sql
    }

    /// The union of the branches enclosed in a select `u` that projects what
    /// `outer` says, a stream page's seek after its coordinate, and the
    /// read's order and window over the union's rows.
    fn wrapped(
        &self,
        clauses: Clauses<'_>,
        select: &SelectList<'_, 'm>,
        outer: Outer,
    ) -> (String, Vec<Placeholder<ReadInput>>) {
        let branches: Vec<_> = self.branches(clauses, select).collect();
        let union = branches
            .iter()
            .map(|(sql, _)| sql.as_str())
            .collect::<Vec<_>>()
            .join(" union all ");
        let mut placeholders: Vec<_> = branches.into_iter().flat_map(|(_, binds)| binds).collect();
        let text = Text::new(self.model, self.binding);
        let row = Row {
            alias: Alias::Union,
            entity: self.entity,
        };
        let dialect = self.binding.dialect();
        let cells: Vec<String> = match outer {
            Outer::Rows => select
                .cell_columns()
                .map(|column| {
                    format!(
                        "{}.{}",
                        row.alias,
                        text.verbatim(Cow::Owned(dialect.quote(column.name()).into_owned()))
                    )
                })
                .chain(
                    clauses
                        .sort_keys
                        .iter()
                        .zip(select.capture_aliases)
                        .map(|(term, alias)| format!("{} {alias}", text.sort_value(row, term))),
                )
                .collect(),
            Outer::Identity => vec![SelectList::identity(&text, row)],
        };
        let union = text.verbatim(Cow::Owned(union));
        let mut sql = format!(
            "select {} from {}",
            cells.join(", "),
            row.alias.introducing(&format!("({union})"))
        );
        if let Window::Stream { seek: Some(nulls) } = clauses.window {
            let _ = write!(
                sql,
                " where {}",
                text.seek(row, clauses.sort_keys, nulls, false)
            );
        }
        sql.push_str(&text.order_by(row, clauses.sort_keys));
        window(&text, &mut sql, clauses.window);
        let (sql, outer) = text.finish(&sql);
        placeholders.extend(outer);
        (sql, placeholders)
    }

    /// The locking read: the table's rows `t0` joined on the whole key to
    /// the key cells of the union of the branches' rows, each branch's
    /// table source numbered after `t0`, then a stream page's seek, the
    /// read's order and window, and the lock on `t0` alone.
    fn locked(
        &self,
        clauses: Clauses<'_>,
        select: &SelectList<'_, 'm>,
    ) -> (String, Vec<Placeholder<ReadInput>>) {
        let text = Text::new(self.model, self.binding).reading_at(*clauses.temporal);
        let root = text.row(self.entity);
        let cells = select.branch(&text, root, 0, clauses.sort_keys);
        let source = text.source(root);
        let unlocked = Clauses {
            lock: ReadLock::None,
            ..clauses
        };
        // Each branch binds the operands its narrowings keep, from the first.
        let start = text.operands.get();
        let union = self
            .concretes
            .iter()
            .enumerate()
            .map(|(index, &concrete)| {
                text.operands.set(start);
                self.branch(&text, (index, concrete), &unlocked, None)
            })
            .collect::<Vec<_>>()
            .join(" union all ");
        text.operands
            .set(start + clauses.predicate.predicate.operands());
        let mut sql = format!(
            "select {cells} from {source} join ({union}) u on {}",
            SelectList::join_back(&text, root, "u")
        );
        if let Window::Stream { seek: Some(nulls) } = clauses.window {
            let _ = write!(
                sql,
                " where {}",
                text.seek(root, clauses.sort_keys, nulls, false)
            );
        }
        sql.push_str(&text.order_by(root, clauses.sort_keys));
        window(&text, &mut sql, clauses.window);
        let _ = write!(
            sql,
            " {}",
            self.binding.dialect().shared_lock_clause(root.alias)
        );
        text.finish(&sql)
    }
}

/// The cap and offset `window` puts on a select.
fn window(text: &Text<'_>, sql: &mut String, window: &Window) {
    match window {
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
}
