use parallax::prelude::*;
use parallax::{Inserted, Node, ScopedDatabase, TransactionContext, Wire};

#[derive(Entity)]
#[parallax(table = "wallet")]
pub struct Wallet {
    #[parallax(primary_key)]
    pub id: i64,
    pub balance: i64,
}

async fn insert(db: &ScopedDatabase, other: &ScopedDatabase) -> Result<(), parallax::Error> {
    let theirs = other.find(Wallet::filter(|w| w.id.eq(1))).one().await?;
    db.transact(async |tx| {
        let ours = tx.find(Wallet::filter(|w| w.id.eq(1))).one().await?;
        tx.insert(ours).await?;
        tx.insert(theirs.clone()).await?;
        let inserted = tx.insert(Wallet { id: 2, balance: 0 }).await?;
        tx.insert(inserted).await?;
        Ok(())
    })
    .await
}

async fn insert_wire(
    tx: &TransactionContext,
    read: Node<Wire>,
    inserted: Inserted<Wire>,
) -> Result<(), parallax::Error> {
    tx.insert(read).await?;
    tx.insert(inserted).await?;
    Ok(())
}

fn main() {}
