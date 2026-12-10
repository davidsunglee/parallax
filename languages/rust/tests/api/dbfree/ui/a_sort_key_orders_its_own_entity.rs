use parallax::prelude::*;

#[derive(Entity)]
#[parallax(table = "wallet")]
pub struct Wallet {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "reading")]
pub struct Reading {
    #[parallax(primary_key)]
    pub id: i64,
}

fn main() {
    let _ = Wallet::all().order_by(|_| Reading::FIELDS.id.asc());
}
