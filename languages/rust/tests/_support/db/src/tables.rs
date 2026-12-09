//! The create-only DDL a test's tables are provisioned with: each mapping
//! owner's columns in table order, placed where the binding resolves them.

use parallax_core::{
    Binding, ColumnSlot, DomainModel, EntityMetadata, NeutralType, SlotContributor, resolve,
};

use crate::failed;

fn column_type(neutral_type: NeutralType) -> &'static str {
    match neutral_type {
        NeutralType::Boolean => "boolean",
        NeutralType::Int32 => "integer",
        NeutralType::Int64 => "bigint",
        NeutralType::Float32 => "real",
        NeutralType::Float64 => "double precision",
        NeutralType::String => "text",
        other => failed(
            "the fixture generates no column of this type yet",
            format!("{other:?}"),
        ),
    }
}

/// The column definition of `slot`, which an attribute contributes.
fn column(entity: EntityMetadata<'_>, slot: &ColumnSlot) -> String {
    let SlotContributor::Attribute(member) = slot.contributor() else {
        failed(
            "the fixture generates only attribute columns yet",
            slot.column(),
        )
    };
    let attribute = entity.member(*member);
    let quote = |identifier| parallax_postgres::DIALECT.quote(identifier).into_owned();
    format!(
        "{} {}{}{}",
        quote(slot.column()),
        column_type(attribute.neutral_type()),
        if slot.nullable() { "" } else { " not null" },
        if attribute.is_primary_key() {
            " primary key"
        } else {
            ""
        },
    )
}

/// The statements that create every schema and table `binding` places the
/// model's row owners in.
pub(crate) fn ddl(model: &DomainModel, binding: &Binding) -> String {
    let resolved = resolve(binding, model)
        .unwrap_or_else(|refusal| failed("the test binding does not place the model", refusal));
    let quote = |identifier| parallax_postgres::DIALECT.quote(identifier).into_owned();
    model
        .entities()
        .filter_map(|entity| {
            let layout = entity.layout()?;
            let table = resolved.table(entity)?;
            let schemas = table
                .qualifier()
                .iter()
                .map(|schema| format!("create schema if not exists {};", quote(schema)));
            let columns: Vec<String> = layout
                .columns()
                .iter()
                .map(|slot| column(entity, slot))
                .collect();
            Some(
                schemas
                    .chain([format!(
                        "create table {} ({});",
                        table.sql_reference(),
                        columns.join(", ")
                    )])
                    .collect::<Vec<_>>()
                    .join("\n"),
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}
