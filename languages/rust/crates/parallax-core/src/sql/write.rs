//! The write renderers: keyed inserts, updates and deletes, and grouped
//! effects joined to a source of one row per effect.

use std::borrow::Cow;
use std::fmt::Write as _;

use super::text::{key_join, table_reference};
use super::{Address, Placeholder, Rows, StatementTemplate, WriteInput};
use crate::database_binding::ResolvedBinding;
use crate::dialect::Dialect;
use crate::model::{DomainModel, EntityMetadata, MemberPosition};
use crate::value::MemberMask;

/// The kind of write a statement makes, the members it writes, and the rows
/// it opens or addresses.
#[derive(Clone, Copy)]
pub(super) enum Write<'s> {
    Insert(&'s MemberMask, Rows),
    Update(&'s MemberMask, Address),
    Delete(Address),
}

/// How a write binds each column's values: one value, or an array of each
/// step's.
#[derive(Clone, Copy)]
enum Form {
    Scalar,
    Array,
}

/// The columns a write names, unqualified and in table order, each with the
/// member it stores.
struct WrittenColumns<'c>(Vec<(Cow<'c, str>, MemberPosition)>);

impl WrittenColumns<'_> {
    /// The columns `entity`'s mapping stores the members `written` names in,
    /// in table order.
    fn of<'c>(
        entity: EntityMetadata<'c>,
        dialect: &Dialect,
        written: impl Fn(MemberPosition) -> bool,
    ) -> WrittenColumns<'c> {
        #[expect(clippy::expect_used, reason = "only a row-owning entity is written")]
        let mapping = entity
            .mapping()
            .expect("a write addresses a row-owning entity");
        let mut columns: Vec<_> = (0..entity.attributes().count())
            .map(MemberPosition::new)
            .filter(|&member| written(member))
            .filter_map(|member| mapping.column_of(member).map(|column| (column, member)))
            .collect();
        columns.sort_by_key(|(column, _)| column.index());
        WrittenColumns(
            columns
                .into_iter()
                .map(|(column, member)| {
                    (dialect.quote(mapping.table().column(column).name()), member)
                })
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
            .map(|&(_, member)| match form {
                Form::Scalar => {
                    placeholders.push(Placeholder::Scalar(input(member)));
                    "?".to_owned()
                }
                Form::Array => {
                    let element = entity.member(member).neutral_type();
                    placeholders.push(Placeholder::Array(element, input(member)));
                    dialect.array_parameter(element)
                }
            })
            .collect()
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
/// present columns, an update's assigned ones, and the key columns that
/// address rows, followed by a gated write's version column.
pub(super) fn render_write(
    write: Write<'_>,
    model: &DomainModel,
    entity: EntityMetadata<'_>,
    binding: &ResolvedBinding,
) -> StatementTemplate {
    let dialect = binding.dialect();
    let columns =
        |written: &dyn Fn(MemberPosition) -> bool| WrittenColumns::of(entity, dialect, written);
    let keys = columns(&|member| entity.member(member).is_primary_key());
    let mut placeholders = Vec::new();
    let address = |address: Address, placeholders: &mut Vec<_>| match address {
        Address::Key { gate } => {
            let gate = gate.map_or(WrittenColumns(Vec::new()), |version| {
                columns(&|member| member == version)
            });
            let compared = [
                keys.parameters(
                    (entity, dialect),
                    Form::Scalar,
                    WriteInput::Member,
                    placeholders,
                ),
                gate.parameters(
                    (entity, dialect),
                    Form::Scalar,
                    |_| WriteInput::ObservedVersion,
                    placeholders,
                ),
            ]
            .concat();
            WrittenColumns(keys.0.iter().chain(&gate.0).cloned().collect())
                .pairs(&compared, " and ")
        }
        Address::Keys => {
            let arrays = keys.parameters(
                (entity, dialect),
                Form::Array,
                WriteInput::Member,
                placeholders,
            );
            format!("{} = any({})", keys.names(), arrays.join(", "))
        }
    };
    let table = table_reference(model, entity, binding);
    let sql = match write {
        Write::Insert(stated, rows) => {
            let written = columns(&|member| {
                entity.member(member).is_primary_key() || stated.contains(member)
            });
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
        Write::Update(stated, target) => {
            let written = columns(&|member| stated.contains(member));
            let assigned = written.parameters(
                (entity, dialect),
                Form::Scalar,
                WriteInput::Member,
                &mut placeholders,
            );
            let addressed = address(target, &mut placeholders);
            format!(
                "update {table} set {} where {addressed}",
                written.pairs(&assigned, ", ")
            )
        }
        Write::Delete(target) => {
            let addressed = address(target, &mut placeholders);
            format!("delete from {table} where {addressed}")
        }
    };
    StatementTemplate {
        sql: sql.into(),
        member_cells: Box::default(),
        capture_cells: Box::default(),
        read_placeholders: Box::default(),
        write_placeholders: placeholders.into(),
    }
}

/// A grouped effect: an update assigning the `stated` members, or a
/// deletion, of the rows a source of one row per effect joins on the whole
/// key, returning the source ordinal of each row it changed or removed. The
/// source's columns are the key column, then the gate's version, then each
/// assigned column in table order; the assignments read each from its
/// source column, the version advance last.
pub(super) fn render_grouped(
    model: &DomainModel,
    entity: EntityMetadata<'_>,
    binding: &ResolvedBinding,
    stated: Option<&MemberMask>,
    gate: Option<MemberPosition>,
) -> StatementTemplate {
    let dialect = binding.dialect();
    let table = table_reference(model, entity, binding);
    let keys = WrittenColumns::of(entity, dialect, |member| {
        entity.member(member).is_primary_key()
    });
    let gated = gate.map_or(WrittenColumns(Vec::new()), |version| {
        WrittenColumns::of(entity, dialect, |member| member == version)
    });
    let assigned = stated.map_or(WrittenColumns(Vec::new()), |stated| {
        WrittenColumns::of(entity, dialect, |member| stated.contains(member))
    });
    let mut placeholders = Vec::new();
    let arrays: Vec<String> = [
        keys.parameters(
            (entity, dialect),
            Form::Array,
            WriteInput::Member,
            &mut placeholders,
        ),
        gated.parameters(
            (entity, dialect),
            Form::Array,
            |_| WriteInput::ObservedVersion,
            &mut placeholders,
        ),
        assigned.parameters(
            (entity, dialect),
            Form::Array,
            WriteInput::Member,
            &mut placeholders,
        ),
    ]
    .concat();
    let source = format!(
        "unnest({}) with ordinality v({}, ord)",
        arrays.join(", "),
        (1..=arrays.len())
            .map(|column| format!("c{column}"))
            .collect::<Vec<_>>()
            .join(", "),
    );
    let mut predicate = key_join(entity, dialect, |place, column| {
        format!("t.{column} = v.c{}", place + 1)
    });
    if let Some((column, _)) = gated.0.first() {
        let _ = write!(predicate, " and t.{column} = v.c{}", keys.len() + 1);
    }
    let sql = match stated {
        Some(_) => {
            let first = keys.len() + gated.len() + 1;
            let (advance, rest): (Vec<_>, Vec<_>) = assigned
                .0
                .iter()
                .enumerate()
                .map(|(index, (column, member))| {
                    (format!("{column} = v.c{}", first + index), member)
                })
                .partition(|(_, member)| entity.version_member() == Some(**member));
            let assignments = rest
                .into_iter()
                .chain(advance)
                .map(|(assignment, _)| assignment)
                .collect::<Vec<_>>()
                .join(", ");
            format!(
                "update {table} t set {assignments} from {source} where {predicate} returning v.ord"
            )
        }
        None => format!("delete from {table} t using {source} where {predicate} returning v.ord"),
    };
    StatementTemplate {
        sql: sql.into(),
        member_cells: Box::default(),
        capture_cells: Box::default(),
        read_placeholders: Box::default(),
        write_placeholders: placeholders.into(),
    }
}
