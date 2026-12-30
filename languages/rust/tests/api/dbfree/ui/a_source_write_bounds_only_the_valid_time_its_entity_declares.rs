use parallax::prelude::*;
use parallax::{Inserted, Node, Timestamp, TransactionContext};

#[derive(Entity)]
#[parallax(table = "wallet")]
pub struct Wallet {
    #[parallax(primary_key)]
    pub id: i64,
    pub balance: i64,
}

#[derive(Entity)]
#[parallax(table = "balance", temporality = transaction_time)]
pub struct Balance {
    #[parallax(primary_key)]
    pub id: i64,
    pub amount: i64,
}

#[derive(Entity)]
#[parallax(table = "price", temporality = bitemporal)]
pub struct Price {
    #[parallax(primary_key)]
    pub id: i64,
    pub amount: i64,
}

async fn write(
    tx: &TransactionContext,
    read: &Node<Price>,
    inserted: &Inserted<Price>,
    balance: &Node<Balance>,
    wallet: &Node<Wallet>,
    june: Timestamp,
) {
    let _ = tx.amend(read.edit(|p| p.amount.set(1))).until(june).await;
    let _ = tx.terminate(inserted).until(june).await;
    let _ = tx.amend(read.edit(|p| p.amount.set(1))).valid_from(june);
    let _ = tx.terminate(inserted).valid_from(june);
    let _ = tx.replace(read.edit(|p| p.amount.set(1))).valid_from(june);
    let _ = tx.amend(balance.edit(|b| b.amount.set(1))).until(june);
    let _ = tx.terminate(balance).until(june);
    let _ = tx.amend(wallet.edit(|w| w.balance.set(1))).until(june);
}

fn main() {}
