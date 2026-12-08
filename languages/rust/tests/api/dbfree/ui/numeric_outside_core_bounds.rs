use parallax::prelude::*;

#[derive(Entity)]
#[parallax(table = "invoices")]
pub struct Invoice {
    #[parallax(primary_key)]
    pub id: i64,
    #[parallax(numeric(2, 5))]
    pub total: rust_decimal::Decimal,
}

fn main() {}
