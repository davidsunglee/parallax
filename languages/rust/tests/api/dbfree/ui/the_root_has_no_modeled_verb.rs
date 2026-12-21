use parallax::prelude::*;
use parallax::Database;

#[derive(Entity)]
#[parallax(table = "wallet")]
pub struct Wallet {
    #[parallax(primary_key)]
    pub id: i64,
    pub balance: i64,
}

async fn find(database: &Database) -> Result<(), parallax::Error> {
    database.find(Wallet::filter(|w| w.id.eq(1))).one().await?;
    Ok(())
}

async fn page(database: &Database) -> Result<(), parallax::Error> {
    database.page(Wallet::filter(|w| w.id.eq(1)), 10).await?;
    Ok(())
}

fn stream(database: &Database) {
    database.stream(Wallet::filter(|w| w.id.eq(1)));
}

async fn transact(database: &Database) -> Result<(), parallax::Error> {
    database.transact(async |_| Ok(())).await
}

async fn read_only(database: &Database) -> Result<(), parallax::Error> {
    database.read_only(async |_| Ok(())).await
}

fn main() {}
