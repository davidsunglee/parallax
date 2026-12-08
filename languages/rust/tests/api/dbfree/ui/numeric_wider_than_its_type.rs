use parallax::prelude::*;

#[derive(Entity)]
#[parallax(table = "invoices")]
pub struct Invoice {
    #[parallax(primary_key)]
    pub id: i64,
    #[parallax(numeric(30, 2))]
    pub total: rust_decimal::Decimal,
}

fn main() {}
