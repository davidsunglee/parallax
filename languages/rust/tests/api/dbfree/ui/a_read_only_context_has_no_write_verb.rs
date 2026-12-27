use parallax::prelude::*;
use parallax::ScopedDatabase;

#[derive(Entity)]
#[parallax(table = "wallet")]
pub struct Wallet {
    #[parallax(primary_key)]
    pub id: i64,
    pub balance: i64,
}

async fn write(db: &ScopedDatabase) -> Result<(), parallax::Error> {
    db.read_only(async |tx| {
        tx.insert(Wallet { id: 1, balance: 0 }).await?;
        tx.next_key::<Wallet>().await?;
        tx.next_key_of("Wallet").await?;
        Ok(())
    })
    .await
}

fn main() {}
