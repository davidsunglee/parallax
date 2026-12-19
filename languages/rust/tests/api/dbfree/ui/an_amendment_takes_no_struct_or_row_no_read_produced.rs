use parallax::prelude::*;
use parallax::{ScopedDatabase, Wire};

#[derive(Entity)]
#[parallax(table = "wallet")]
pub struct Wallet {
    #[parallax(primary_key)]
    pub id: i64,
    pub balance: i64,
}

async fn amend(db: &ScopedDatabase) -> Result<(), parallax::Error> {
    db.transact(async |tx| {
        tx.amend(Wallet { id: 1, balance: 0 }.edit(|w| w.balance.set(5)))
            .await?;
        tx.amend(Wire::object("Wallet").set("id", 1_i64).edit(|row| row.set("balance", 5_i64)))
            .await?;
        Ok(())
    })
    .await
}

fn main() {}
