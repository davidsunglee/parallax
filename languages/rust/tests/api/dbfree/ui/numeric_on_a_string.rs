use parallax::prelude::*;

#[derive(Entity)]
#[parallax(table = "invoices")]
pub struct Invoice {
    #[parallax(primary_key)]
    pub id: i64,
    #[parallax(numeric(18, 2))]
    pub total: String,
}

fn main() {}
