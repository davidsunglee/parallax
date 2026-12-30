use parallax::prelude::*;
use parallax::TransactionContext;

#[derive(Entity)]
#[parallax(table = "wallet")]
pub struct Wallet {
    #[parallax(primary_key)]
    pub id: i64,
    pub balance: i64,
}

#[derive(Entity)]
#[parallax(table = "badge")]
pub struct Badge {
    #[parallax(primary_key, key_sequence("badge_ids"))]
    pub id: i32,
    pub holder: String,
}

async fn allocate(tx: &TransactionContext) -> Result<(), parallax::Error> {
    let _: i32 = tx.next_key::<Badge>().await?;
    let _: i64 = tx.next_key::<Badge>().await?;
    tx.next_key::<Wallet>().await?;
    Ok(())
}

fn main() {}
