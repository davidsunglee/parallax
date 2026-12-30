use parallax::prelude::*;
use parallax::{Timestamp, TransactionContext};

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

async fn write(tx: &TransactionContext, seen: Timestamp, june: Timestamp, september: Timestamp) {
    let _ = Wallet::if_tx_start(1, seen);
    let _ = tx.amend(Price::if_tx_start(1, seen).edit(|p| p.amount.set(1))).await;
    let _ = tx.replace(Price::if_tx_start(1, seen).with(Price { id: 1, amount: 1 })).await;
    let _ = tx.terminate(Price::if_tx_start(1, seen)).await;
    let _ = tx.terminate(Price::if_tx_start(1, seen)).until(september);
    let _ = tx.terminate(Balance::if_tx_start(1, seen)).valid_from(june);
    let _ = tx.amend(Balance::if_tx_start(1, seen).edit(|b| b.amount.set(1))).until(september);
}

fn main() {}
