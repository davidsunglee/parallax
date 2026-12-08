use parallax::prelude::*;

#[derive(Entity)]
#[parallax(table = "invoices")]
pub struct Invoice {
    #[parallax(primary_key)]
    pub id: i64,
    pub total: rust_decimal::Decimal,
}

fn main() {}
