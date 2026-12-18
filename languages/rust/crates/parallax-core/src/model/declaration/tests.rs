use super::{AttributeDeclaration, EntityDeclaration, PrimaryKeyGeneration};
use crate::model::EntityIdentity;
use crate::value::NeutralType;

fn keyed(name: &'static str) -> EntityDeclaration {
    EntityDeclaration::new(EntityIdentity::new(None, name)).attributes([AttributeDeclaration::new(
        "id",
        NeutralType::Int64,
        None,
    )
    .primary_key(Some(PrimaryKeyGeneration::ApplicationAssigned))])
}

#[test]
fn the_primary_key_index_is_named_for_the_table_or_the_entity() {
    let named = |declaration: EntityDeclaration| {
        EntityDeclaration::primary_key_index_name_for(
            &declaration.identity,
            declaration.table.as_deref(),
        )
    };
    assert_eq!(named(keyed("Rate").table(Some("rates"))), "rates_pk");
    assert_eq!(
        named(keyed("Line").table(Some("OrderLines"))),
        "order_lines_pk"
    );
    assert_eq!(named(keyed("TaxRate")), "tax_rate_pk");
}
