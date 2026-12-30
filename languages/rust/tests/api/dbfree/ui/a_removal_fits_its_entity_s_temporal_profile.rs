use parallax::prelude::*;
use parallax::{Node, TransactionContext};

#[derive(Entity)]
#[parallax(table = "wallet")]
pub struct Wallet {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "balance", temporality = transaction_time)]
pub struct Balance {
    #[parallax(primary_key)]
    pub id: i64,
}

async fn remove(tx: &TransactionContext, wallet: &Node<Wallet>, balance: &Node<Balance>) {
    let _ = tx.delete(balance).await;
    let _ = tx.terminate(wallet).await;
    let _ = tx.delete(wallet).await;
    let _ = tx.terminate(balance).await;
}

fn main() {}
