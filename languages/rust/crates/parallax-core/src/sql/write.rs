//! The write renderers: keyed inserts, updates and deletes, and grouped
//! effects joined to a source of one row per effect.

use std::borrow::Cow;
use std::fmt::Write as _;

use super::temporal::open;
use super::text::{FamilyTags, family_tags, table_reference};
use super::{Address, Assigned, Placeholder, Rows, StatementTemplate, WriteInput};
use crate::database_binding::ResolvedBinding;
use crate::dialect::Dialect;
use crate::model::{DomainModel, EntityMetadata, MemberPosition, TemporalDimension};
use crate::neutral_type::NeutralType;
use crate::temporal_read::{axis_members, is_endpoint};
use crate::value::{MemberMask, Value};

/// The kind of write a statement makes, the members it writes, and the rows
/// it opens or addresses.
#[derive(Clone, Copy)]
pub(super) enum Write<'s> {
    Insert(&'s MemberMask, Rows),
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

/// What a written column holds: a member's value, or the tag of the
/// concrete subtype whose rows share its family's table.
#[derive(Clone, Copy)]
enum Cell<'c> {
    Member(MemberPosition),
    Tag(&'c Value),
}

/// The columns a write names, unqualified and in table order, each with
/// what it holds.
struct WrittenColumns<'c>(Vec<(Cow<'c, str>, Cell<'c>)>);

impl<'c> WrittenColumns<'c> {
    fn keys(entity: EntityMetadata<'c>, dialect: &Dialect) -> Self {
        Self::of(entity, dialect, |member| {
            entity.member(member).is_primary_key()
        })
    }

    /// The columns `entity`'s mapping stores the members `written` names in,
    /// in table order.
    fn of(
        entity: EntityMetadata<'c>,
        dialect: &Dialect,
        written: impl Fn(MemberPosition) -> bool,
    ) -> Self {
        Self::tagged(entity, dialect, written, None)
    }

    /// The columns [`of`](Self::of) names, with the tag column `guard`
    /// names, where it names one, in its place in table order.
    fn tagged(
        entity: EntityMetadata<'c>,
        dialect: &Dialect,
        written: impl Fn(MemberPosition) -> bool,
        guard: Option<FamilyTags<'c>>,
    ) -> Self {
        #[expect(clippy::expect_used, reason = "only a row-owning entity is written")]
        let mapping = entity
            .mapping()
            .expect("a write addresses a row-owning entity");
        let table = mapping.table();
        let mut columns: Vec<_> = mapping
            .stored_members()
            .filter(|&(member, _)| written(member))
            .map(|(member, column)| (column.index(), table.column(column), Cell::Member(member)))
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

    /// Each column's parameter in `form`, cast to its member's type where it
    /// is an array, its placeholder binding what `input` says for its member
    /// pushed onto `placeholders`.
    fn parameters(
        &self,
        (entity, dialect): (EntityMetadata<'_>, &Dialect),
        form: Form,
        input: impl Fn(MemberPosition) -> WriteInput,
        placeholders: &mut Vec<Placeholder<WriteInput>>,
    ) -> Vec<String> {
        self.0
            .iter()
            .map(|&(_, cell)| match (form, cell) {
                (Form::Scalar, Cell::Member(member)) => {
                    placeholders.push(Placeholder::Scalar(input(member)));
                    "?".to_owned()
                }
                (Form::Scalar, Cell::Tag(tag)) => {
                    placeholders.push(Placeholder::Fixed(tag.clone()));
                    "?".to_owned()
                }
                (Form::Array, Cell::Member(member)) => {
                    let element = entity.member(member).neutral_type();
                    placeholders.push(Placeholder::Array(element, input(member)));
                    dialect.array_parameter(element)
                }
                (Form::Array, Cell::Tag(tag)) => {
                    #[expect(clippy::expect_used, reason = "an accepted entity has a key")]
                    let key = entity.key_members().next().expect("an entity has a key");
                    let element = NeutralType::String;
                    placeholders.push(Placeholder::Repeated(element, tag.clone(), input(key)));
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
                |member| {
                    entity.member(member).is_primary_key()
                        || stated.contains(member)
                        || is_endpoint(entity, member)
                },
                family_tags(entity),
            );
            let form = match rows {
                Rows::One => Form::Scalar,
                Rows::Many => Form::Array,
            };
            let parameters = written.parameters(
                (entity, dialect),
                form,
                WriteInput::Member,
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
                        WrittenColumns::of(entity, dialect, |member| stated.contains(member));
                    let parameters = written.parameters(
                        (entity, dialect),
                        Form::Scalar,
                        WriteInput::Member,
                        &mut placeholders,
                    );
                    written.pairs(&parameters, ", ")
                }
                Assigned::Itself(kept) => {
                    WrittenColumns::of(entity, dialect, |member| kept.contains(member)).kept("")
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
                  input: &dyn Fn(MemberPosition) -> WriteInput,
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
                WriteInput::Member,
                placeholders,
            );
            return std::iter::once(format!("{} = any({})", keys.names(), arrays.join(", ")))
                .chain(scalar(&tag, &WriteInput::Member, placeholders))
                .collect::<Vec<_>>()
                .join(" and ");
        }
    };
    let gated = gate.map_or(WrittenColumns(Vec::new()), |gate| {
        WrittenColumns::of(entity, dialect, |member| member == gate)
    });
    let milestone = matches!(target, Address::Milestone { .. });
    let mut compared: Vec<String> = [
        scalar(&keys, &WriteInput::Member, placeholders),
        scalar(&tag, &WriteInput::Member, placeholders),
        milestone
            .then(|| {
                scalar(
                    &valid_end(entity, dialect),
                    &WriteInput::Member,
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
    let end = axis_members(entity)
        .find(|axis| axis.dimension == TemporalDimension::ValidTime)
        .map(|axis| axis.end);
    WrittenColumns::of(entity, dialect, |member| Some(member) == end)
}

/// The column holding the Transaction-Time end of `entity`'s milestones,
/// quoted, which every current milestone's address names open.
fn transaction_end<'e>(entity: EntityMetadata<'e>, dialect: &Dialect) -> Cow<'e, str> {
    let end = axis_members(entity)
        .find(|axis| axis.dimension == TemporalDimension::TransactionTime)
        .map(|axis| axis.end);
    let mut ends = WrittenColumns::of(entity, dialect, |member| Some(member) == end).0;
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
    (gate, milestone): (Option<MemberPosition>, bool),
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
        WrittenColumns::of(entity, dialect, |member| member == gate)
    });
    let valued = match assigned {
        Some(Assigned::Values(stated)) => {
            WrittenColumns::of(entity, dialect, |member| stated.contains(member))
        }
        Some(Assigned::Itself(_)) | None => WrittenColumns(Vec::new()),
    };
    let mut placeholders = Vec::new();
    let arrays: Vec<String> = [
        keys.parameters(
            (entity, dialect),
            Form::Array,
            WriteInput::Member,
            &mut placeholders,
        ),
        ends.parameters(
            (entity, dialect),
            Form::Array,
            WriteInput::Member,
            &mut placeholders,
        ),
        gated.parameters(
            (entity, dialect),
            Form::Array,
            |_| WriteInput::Starting,
            &mut placeholders,
        ),
        valued.parameters(
            (entity, dialect),
            Form::Array,
            WriteInput::Member,
            &mut placeholders,
        ),
    ]
    .into_iter()
    .flatten()
    .collect();
    let source = format!(
        "unnest({}) with ordinality v({}, ord)",
        arrays.join(", "),
        (1..=arrays.len())
            .map(|column| format!("c{column}"))
            .collect::<Vec<_>>()
            .join(", "),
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
        WriteInput::Member,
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
    let sql = match grouped_assignments((entity, dialect), assigned, &valued, first) {
        Some(assignments) => format!(
            "update {table} t set {assignments} from {source} where {predicate} returning v.ord"
        ),
        None => format!("delete from {table} t using {source} where {predicate} returning v.ord"),
    };
    write_template(sql, placeholders)
}

/// What a grouped effect's `assigned` assignments set, none for a
/// deletion: each `valued` column its source column, numbered from `first`,
/// the version advance last, or each kept column its own value.
fn grouped_assignments(
    (entity, dialect): (EntityMetadata<'_>, &Dialect),
    assigned: Option<&Assigned>,
    valued: &WrittenColumns<'_>,
    first: usize,
) -> Option<String> {
    match assigned? {
        Assigned::Values(_) => {
            let (advance, rest): (Vec<_>, Vec<_>) = valued
                .0
                .iter()
                .enumerate()
                .map(|(index, (column, member))| {
                    (format!("{column} = v.c{}", first + index), member)
                })
                .partition(|(_, cell)| {
                    matches!(cell, Cell::Member(member) if entity.version_member() == Some(*member))
                });
            Some(
                rest.into_iter()
                    .chain(advance)
                    .map(|(assignment, _)| assignment)
                    .collect::<Vec<_>>()
                    .join(", "),
            )
        }
        Assigned::Itself(kept) => {
            Some(WrittenColumns::of(entity, dialect, |member| kept.contains(member)).kept("t."))
        }
    }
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
