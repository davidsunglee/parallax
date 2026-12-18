//! The write renderers: keyed inserts, updates and deletes, and grouped
//! effects joined to a source of one row per effect.

use std::borrow::Cow;
use std::fmt::Write as _;

use super::temporal::open;
use super::text::{FamilyTags, family_tags, table_reference};
use super::{Address, Assigned, Placeholder, Rows, StatementTemplate, WriteInput};
use crate::database_binding::ResolvedBinding;
use crate::dialect::Dialect;
use crate::model::{DomainModel, EntityMetadata, FieldPosition, FieldShape, TemporalDimension};
use crate::neutral_type::NeutralType;
use crate::storage_layout::ColumnType;
use crate::temporal_read::{axis_fields, is_endpoint};
use crate::value::{FieldMask, Value};

/// The kind of write a statement makes, the fields it writes, and the rows
/// it opens or addresses.
#[derive(Clone, Copy)]
pub(super) enum Write<'s> {
    Insert(&'s FieldMask, Rows),
    Update(&'s Assigned, Address),
    Delete(Address),
}

/// How a write binds each column's values: one value, or an array of each
/// step's.
#[derive(Clone, Copy)]
enum Form {
    Scalar,
    Array,
}

/// What a written column holds: a field's value, a field's document, the
/// shared document an insertion writes whole or an update merges its
/// assigned fields into, the keys of each assigned nullable one removed
/// first, or the tag of the concrete subtype whose rows share its family's
/// table.
#[derive(Clone)]
enum Cell<'c> {
    Field(FieldPosition),
    Document(FieldPosition),
    Shared,
    Merged(Vec<&'c str>),
    Tag(&'c Value),
}

/// How a write names the shared document of rows that lay their fields out
/// as one: an insertion's whole, or an update's merge where it assigns one
/// of the document's fields.
#[derive(Clone, Copy)]
enum SharedWrite {
    Whole,
    Merged,
}

/// The columns a write names, unqualified and in table order, each with
/// what it holds.
struct WrittenColumns<'c>(Vec<(Cow<'c, str>, Cell<'c>)>);

impl<'c> WrittenColumns<'c> {
    fn keys(entity: EntityMetadata<'c>, dialect: &Dialect) -> Self {
        Self::of(entity, dialect, |field| is_key(entity, field))
    }

    /// The columns `entity`'s mapping stores the fields `written` names in,
    /// in table order, the shared document merging those it holds.
    fn of(
        entity: EntityMetadata<'c>,
        dialect: &Dialect,
        written: impl Fn(FieldPosition) -> bool,
    ) -> Self {
        Self::tagged(entity, dialect, written, (None, SharedWrite::Merged))
    }

    /// The columns [`of`](Self::of) names, with the tag column `guard`
    /// names, where it names one, in its place in table order, and the
    /// shared document as `shared` writes it.
    fn tagged(
        entity: EntityMetadata<'c>,
        dialect: &Dialect,
        written: impl Fn(FieldPosition) -> bool,
        (guard, shared): (Option<FamilyTags<'c>>, SharedWrite),
    ) -> Self {
        #[expect(clippy::expect_used, reason = "only a row-owning entity is written")]
        let mapping = entity
            .mapping()
            .expect("a write addresses a row-owning entity");
        let table = mapping.table();
        let document = mapping.shared_document().and_then(|document| {
            let assigned: Vec<&FieldShape> = document
                .fields
                .iter()
                .zip(document.shape.fields())
                .filter(|&(&field, _)| written(field))
                .map(|(_, shape)| shape)
                .collect();
            let cell = match shared {
                SharedWrite::Whole => Cell::Shared,
                SharedWrite::Merged if assigned.is_empty() => return None,
                SharedWrite::Merged => Cell::Merged(
                    assigned
                        .into_iter()
                        .filter(|shape| shape.nullable())
                        .map(FieldShape::name)
                        .collect(),
                ),
            };
            Some((document.column.index(), table.column(document.column), cell))
        });
        let mut columns: Vec<_> = mapping
            .stored_fields()
            .filter(|&(field, _)| written(field))
            .map(|(field, position)| {
                let column = table.column(position);
                let cell = match column.data_type() {
                    ColumnType::Document => Cell::Document(field),
                    ColumnType::Scalar { .. } => Cell::Field(field),
                };
                (position.index(), column, cell)
            })
            .chain(document)
            .collect();
        if let Some(guard) = guard {
            let place = columns.partition_point(|&(position, _, _)| position < guard.position);
            columns.insert(
                place,
                (guard.position, guard.column, Cell::Tag(guard.written())),
            );
        }
        WrittenColumns(
            columns
                .into_iter()
                .map(|(_, column, cell)| (dialect.quote(column.name()), cell))
                .collect(),
        )
    }

    /// The columns in their order, but the version advance's last, where
    /// `set` binds it (`m-sql` *Versioned UPDATE and DELETE*).
    fn advance_last(mut self, entity: EntityMetadata<'_>) -> Self {
        self.0.sort_by_key(|(_, cell)| advances(entity, cell));
        self
    }

    /// The tag column `guard` names, alone, or no column.
    fn guard(dialect: &Dialect, guard: Option<FamilyTags<'c>>) -> Self {
        WrittenColumns(
            guard
                .map(|guard| {
                    (
                        dialect.quote(guard.column.name()),
                        Cell::Tag(guard.written()),
                    )
                })
                .into_iter()
                .collect(),
        )
    }

    fn names(&self) -> String {
        self.0
            .iter()
            .map(|(column, _)| column.as_ref())
            .collect::<Vec<_>>()
            .join(", ")
    }

    fn len(&self) -> usize {
        self.0.len()
    }

    /// Each column's parameter in `form`, cast to its field's type where it
    /// is an array, its placeholder binding what `input` says for its field
    /// pushed onto `placeholders`.
    fn parameters(
        &self,
        (entity, dialect): (EntityMetadata<'_>, &Dialect),
        form: Form,
        input: impl Fn(FieldPosition) -> WriteInput,
        placeholders: &mut Vec<Placeholder<WriteInput>>,
    ) -> Vec<String> {
        self.0
            .iter()
            .map(|(column, cell)| match (form, cell) {
                (Form::Scalar, Cell::Shared) => {
                    placeholders.push(Placeholder::Json(WriteInput::Shared));
                    "?".to_owned()
                }
                (Form::Scalar, Cell::Merged(removed)) => {
                    let removed = removed_keys(dialect, removed, placeholders);
                    placeholders.push(Placeholder::Json(WriteInput::Shared));
                    dialect.document_merge(column, removed.as_deref(), dialect.document_parameter())
                }
                (Form::Array, Cell::Shared | Cell::Merged(_)) => {
                    placeholders.push(Placeholder::JsonArray(WriteInput::Shared));
                    dialect.document_array_parameter()
                }
                (Form::Scalar, Cell::Field(field)) => {
                    placeholders.push(Placeholder::Scalar(input(*field)));
                    "?".to_owned()
                }
                (Form::Scalar, Cell::Document(field)) => {
                    placeholders.push(Placeholder::Json(input(*field)));
                    "?".to_owned()
                }
                (Form::Array, Cell::Document(field)) => {
                    placeholders.push(Placeholder::JsonArray(input(*field)));
                    dialect.document_array_parameter()
                }
                (Form::Scalar, Cell::Tag(tag)) => {
                    placeholders.push(Placeholder::Fixed((*tag).clone()));
                    "?".to_owned()
                }
                (Form::Array, Cell::Field(field)) => {
                    let element = entity.field(*field).neutral_type();
                    placeholders.push(Placeholder::Array(element, input(*field)));
                    dialect.array_parameter(element)
                }
                (Form::Array, Cell::Tag(tag)) => {
                    #[expect(clippy::expect_used, reason = "an accepted entity has a key")]
                    let key = entity.key_fields().next().expect("an entity has a key");
                    let element = NeutralType::String;
                    placeholders.push(Placeholder::Repeated(element, (*tag).clone(), input(key)));
                    dialect.array_parameter(element)
                }
            })
            .collect()
    }

    /// Each column assigned its own stored value, read from `row`, an alias
    /// and its dot or nothing.
    fn kept(&self, row: &str) -> String {
        self.0
            .iter()
            .map(|(column, _)| format!("{column} = {row}{column}"))
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// Each column compared with, or assigned, its parameter.
    fn pairs(&self, parameters: &[String], separator: &str) -> String {
        self.0
            .iter()
            .zip(parameters)
            .map(|((column, _), parameter)| format!("{column} = {parameter}"))
            .collect::<Vec<_>>()
            .join(separator)
    }
}

/// The placeholder of the keys `removed` an update removes from a shared
/// document before merging, pushed onto `placeholders`; none where it
/// removes none.
fn removed_keys(
    dialect: &Dialect,
    removed: &[&str],
    placeholders: &mut Vec<Placeholder<WriteInput>>,
) -> Option<String> {
    (!removed.is_empty()).then(|| {
        let keys = removed.iter().map(|&key| Value::String(key.to_owned()));
        placeholders.push(Placeholder::FixedArray(NeutralType::String, keys.collect()));
        dialect.array_parameter(NeutralType::String)
    })
}

fn is_key(entity: EntityMetadata<'_>, field: FieldPosition) -> bool {
    entity
        .attribute_at(field)
        .is_some_and(|attribute| attribute.is_primary_key())
}

/// A write names its columns unqualified, in table order: an insert's
/// present columns and every As-Of Axis endpoint, which each opened
/// milestone states, a shared table's tag column among them, an update's
/// assigned ones, and the key columns that address rows, followed by a
/// shared table's tag guard, a milestone's Valid-Time end and open
/// Transaction-Time end, and then a gated write's gate column.
pub(super) fn render_write(
    write: Write<'_>,
    model: &DomainModel,
    entity: EntityMetadata<'_>,
    binding: &ResolvedBinding,
) -> StatementTemplate {
    let dialect = binding.dialect();
    let mut placeholders = Vec::new();
    let table = table_reference(model, entity, binding);
    let sql = match write {
        Write::Insert(stated, rows) => {
            let written = WrittenColumns::tagged(
                entity,
                dialect,
                |field| {
                    is_key(entity, field) || stated.contains(field) || is_endpoint(entity, field)
                },
                (family_tags(entity), SharedWrite::Whole),
            );
            let form = match rows {
                Rows::One => Form::Scalar,
                Rows::Many => Form::Array,
            };
            let parameters = written.parameters(
                (entity, dialect),
                form,
                WriteInput::Field,
                &mut placeholders,
            );
            let source = match rows {
                Rows::One => format!("values ({})", parameters.join(", ")),
                Rows::Many => format!("select * from unnest({})", parameters.join(", ")),
            };
            format!("insert into {table}({}) {source}", written.names())
        }
        Write::Update(assigned, target) => {
            let assignments = match assigned {
                Assigned::Values(stated) => {
                    let written =
                        WrittenColumns::of(entity, dialect, |field| stated.contains(field))
                            .advance_last(entity);
                    let parameters = written.parameters(
                        (entity, dialect),
                        Form::Scalar,
                        WriteInput::Field,
                        &mut placeholders,
                    );
                    written.pairs(&parameters, ", ")
                }
                Assigned::Itself(kept) => {
                    WrittenColumns::of(entity, dialect, |field| kept.contains(field)).kept("")
                }
            };
            let addressed = render_address(target, (entity, dialect), &mut placeholders);
            format!("update {table} set {assignments} where {addressed}")
        }
        Write::Delete(target) => {
            let addressed = render_address(target, (entity, dialect), &mut placeholders);
            format!("delete from {table} where {addressed}")
        }
    };
    write_template(sql, placeholders)
}

/// The condition that addresses `target`'s rows by their key columns, a
/// shared table's tag guard, a milestone's end on each As-Of Axis and a
/// gated write's gate column.
fn render_address(
    target: Address,
    (entity, dialect): (EntityMetadata<'_>, &Dialect),
    placeholders: &mut Vec<Placeholder<WriteInput>>,
) -> String {
    let keys = WrittenColumns::keys(entity, dialect);
    let tag = WrittenColumns::guard(dialect, family_tags(entity));
    let scalar = |columns: &WrittenColumns<'_>,
                  input: &dyn Fn(FieldPosition) -> WriteInput,
                  placeholders: &mut Vec<Placeholder<WriteInput>>| {
        let parameters = columns.parameters((entity, dialect), Form::Scalar, input, placeholders);
        (!parameters.is_empty()).then(|| columns.pairs(&parameters, " and "))
    };
    let gate = match target {
        Address::Key { gate } | Address::Milestone { gate } => gate,
        Address::Keys => {
            let arrays = keys.parameters(
                (entity, dialect),
                Form::Array,
                WriteInput::Field,
                placeholders,
            );
            return std::iter::once(format!("{} = any({})", keys.names(), arrays.join(", ")))
                .chain(scalar(&tag, &WriteInput::Field, placeholders))
                .collect::<Vec<_>>()
                .join(" and ");
        }
    };
    let gated = gate.map_or(WrittenColumns(Vec::new()), |gate| {
        WrittenColumns::of(entity, dialect, |field| field == gate)
    });
    let milestone = matches!(target, Address::Milestone { .. });
    let mut compared: Vec<String> = [
        scalar(&keys, &WriteInput::Field, placeholders),
        scalar(&tag, &WriteInput::Field, placeholders),
        milestone
            .then(|| {
                scalar(
                    &valid_end(entity, dialect),
                    &WriteInput::Field,
                    placeholders,
                )
            })
            .flatten(),
    ]
    .into_iter()
    .flatten()
    .collect();
    if milestone {
        compared.push(open(&transaction_end(entity, dialect), |placeholder| {
            placeholders.push(placeholder);
            "?"
        }));
    }
    compared.extend(scalar(&gated, &|_| WriteInput::Starting, placeholders));
    compared.join(" and ")
}

/// The column holding the Valid-Time end of `entity`'s milestones, alone,
/// which a milestone's address compares with the end it starts from; no
/// column on an entity without Valid Time.
fn valid_end<'e>(entity: EntityMetadata<'e>, dialect: &Dialect) -> WrittenColumns<'e> {
    let end = axis_fields(entity)
        .find(|axis| axis.dimension == TemporalDimension::ValidTime)
        .map(|axis| axis.end);
    WrittenColumns::of(entity, dialect, |field| Some(field) == end)
}

/// The column holding the Transaction-Time end of `entity`'s milestones,
/// quoted, which every current milestone's address names open.
fn transaction_end<'e>(entity: EntityMetadata<'e>, dialect: &Dialect) -> Cow<'e, str> {
    let end = axis_fields(entity)
        .find(|axis| axis.dimension == TemporalDimension::TransactionTime)
        .map(|axis| axis.end);
    let mut ends = WrittenColumns::of(entity, dialect, |field| Some(field) == end).0;
    ends.pop().map_or(Cow::Borrowed(""), |(column, _)| column)
}

/// A grouped effect: an update making the `assigned` assignments, or a
/// deletion, of the rows a source of one row per effect joins on the whole
/// key and, for current `milestone`s, on the Valid-Time end each starts
/// from and their open Transaction-Time end, returning the source ordinal
/// of each row it changed or removed. The source's columns are the key
/// column, then a milestone's Valid-Time end, then the gate's starting
/// value, then each assigned column in table order; the assignments read
/// each from its source column, the version advance last, while a guard
/// assigns its columns their own values. A shared table's tag guard
/// follows the key's join, then the Valid-Time end's, then the open end,
/// binding once after the tag, and the gate's comparison follows them.
pub(super) fn render_grouped(
    model: &DomainModel,
    entity: EntityMetadata<'_>,
    binding: &ResolvedBinding,
    assigned: Option<&Assigned>,
    (gate, milestone): (Option<FieldPosition>, bool),
) -> StatementTemplate {
    let dialect = binding.dialect();
    let table = table_reference(model, entity, binding);
    let keys = WrittenColumns::keys(entity, dialect);
    let ends = if milestone {
        valid_end(entity, dialect)
    } else {
        WrittenColumns(Vec::new())
    };
    let gated = gate.map_or(WrittenColumns(Vec::new()), |gate| {
        WrittenColumns::of(entity, dialect, |field| field == gate)
    });
    let valued = match assigned {
        Some(Assigned::Values(stated)) => {
            WrittenColumns::of(entity, dialect, |field| stated.contains(field))
        }
        Some(Assigned::Itself(_)) | None => WrittenColumns(Vec::new()),
    };
    // The shared document's merge, in the assignments, removes its keys
    // before the source binds its rows.
    let mut placeholders = Vec::new();
    let removed = valued
        .0
        .iter()
        .find_map(|(_, cell)| match cell {
            Cell::Merged(removed) => Some(removed),
            _ => None,
        })
        .and_then(|removed| removed_keys(dialect, removed, &mut placeholders));
    let source = grouped_source(
        (entity, dialect),
        [&keys, &ends, &gated, &valued],
        &mut placeholders,
    );
    let mut predicate = keys
        .0
        .iter()
        .enumerate()
        .map(|(place, (column, _))| format!("t.{column} = v.c{}", place + 1))
        .collect::<Vec<_>>()
        .join(" and ");
    let tag = WrittenColumns::guard(dialect, family_tags(entity));
    let guarded = tag.parameters(
        (entity, dialect),
        Form::Scalar,
        WriteInput::Field,
        &mut placeholders,
    );
    for (column, parameter) in tag.0.iter().map(|(column, _)| column).zip(&guarded) {
        let _ = write!(predicate, " and t.{column} = {parameter}");
    }
    if let Some((column, _)) = ends.0.first() {
        let _ = write!(predicate, " and t.{column} = v.c{}", keys.len() + 1);
    }
    if milestone {
        let end = open(
            &format!("t.{}", transaction_end(entity, dialect)),
            |placeholder| {
                placeholders.push(placeholder);
                "?"
            },
        );
        let _ = write!(predicate, " and {end}");
    }
    if let Some((column, _)) = gated.0.first() {
        let _ = write!(
            predicate,
            " and t.{column} = v.c{}",
            keys.len() + ends.len() + 1
        );
    }
    let first = keys.len() + ends.len() + gated.len() + 1;
    let sql = match grouped_assignments((entity, dialect), assigned, (&valued, removed), first) {
        Some(assignments) => format!(
            "update {table} t set {assignments} from {source} where {predicate} returning v.ord"
        ),
        None => format!("delete from {table} t using {source} where {predicate} returning v.ord"),
    };
    write_template(sql, placeholders)
}

/// The source a grouped effect reads its steps' rows from: one array of
/// each of `keys`, `ends`, `gated` and `valued` columns' values, in that
/// order, numbered from one beside each row's ordinal.
fn grouped_source(
    (entity, dialect): (EntityMetadata<'_>, &Dialect),
    [keys, ends, gated, valued]: [&WrittenColumns<'_>; 4],
    placeholders: &mut Vec<Placeholder<WriteInput>>,
) -> String {
    let arrays: Vec<String> = [
        keys.parameters(
            (entity, dialect),
            Form::Array,
            WriteInput::Field,
            placeholders,
        ),
        ends.parameters(
            (entity, dialect),
            Form::Array,
            WriteInput::Field,
            placeholders,
        ),
        gated.parameters(
            (entity, dialect),
            Form::Array,
            |_| WriteInput::Starting,
            placeholders,
        ),
        valued.parameters(
            (entity, dialect),
            Form::Array,
            WriteInput::Field,
            placeholders,
        ),
    ]
    .into_iter()
    .flatten()
    .collect();
    format!(
        "unnest({}) with ordinality v({}, ord)",
        arrays.join(", "),
        (1..=arrays.len())
            .map(|column| format!("c{column}"))
            .collect::<Vec<_>>()
            .join(", "),
    )
}

/// What a grouped effect's `assigned` assignments set, none for a
/// deletion: each `valued` column its source column, numbered from `first`,
/// the shared document that column's merge, removing the keys `removed`
/// reads, the version advance last, or each kept column its own value.
fn grouped_assignments(
    (entity, dialect): (EntityMetadata<'_>, &Dialect),
    assigned: Option<&Assigned>,
    (valued, removed): (&WrittenColumns<'_>, Option<String>),
    first: usize,
) -> Option<String> {
    match assigned? {
        Assigned::Values(_) => {
            let (advance, rest): (Vec<_>, Vec<_>) = valued
                .0
                .iter()
                .enumerate()
                .map(|(index, (column, field))| {
                    let source = format!("v.c{}", first + index);
                    let value = match field {
                        Cell::Merged(_) => dialect.document_merge(
                            &format!("t.{column}"),
                            removed.as_deref(),
                            &source,
                        ),
                        _ => source,
                    };
                    (format!("{column} = {value}"), field)
                })
                .partition(|(_, cell)| advances(entity, cell));
            Some(
                rest.into_iter()
                    .chain(advance)
                    .map(|(assignment, _)| assignment)
                    .collect::<Vec<_>>()
                    .join(", "),
            )
        }
        Assigned::Itself(kept) => {
            Some(WrittenColumns::of(entity, dialect, |field| kept.contains(field)).kept("t."))
        }
    }
}

/// Whether `cell` writes `entity`'s version advance.
fn advances(entity: EntityMetadata<'_>, cell: &Cell<'_>) -> bool {
    matches!(cell, Cell::Field(field) if entity.version_field() == Some(*field))
}

fn write_template(sql: String, placeholders: Vec<Placeholder<WriteInput>>) -> StatementTemplate {
    StatementTemplate {
        sql: sql.into(),
        concretes: Box::default(),
        variant_cell: None,
        capture_cells: Box::default(),
        read_placeholders: Box::default(),
        write_placeholders: placeholders.into(),
    }
}
