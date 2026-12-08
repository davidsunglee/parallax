use parallax::prelude::*;

pub struct Ledger {
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "entries")]
#[parallax(many_to_one(ledger: Ledger, join(ledger_id = id)))]
pub struct Entry {
    #[parallax(primary_key)]
    pub id: i64,
    pub ledger_id: i64,
}

fn main() {}
