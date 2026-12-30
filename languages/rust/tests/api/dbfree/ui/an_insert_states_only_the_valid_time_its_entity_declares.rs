use parallax::prelude::*;
use parallax::{Inserted, Timestamp, TransactionContext};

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

#[derive(Entity)]
#[parallax(table = "price", temporality = bitemporal)]
pub struct Price {
    #[parallax(primary_key)]
    pub id: i64,
}

async fn write(tx: &TransactionContext, june: Timestamp, september: Timestamp) {
    let _ = tx.insert(Price { id: 1 }).await;
    let _ = tx.insert(Price { id: 1 }).until(september);
    let _ = tx.insert(Balance { id: 1 }).valid_from(june);
    let _ = tx.insert(Wallet { id: 1 }).until(september);
    let _ = tx.insert(Price { id: 1 }).valid_from(june).valid_from(june);
}

fn inserted(balance: &Inserted<Balance>, price: &Inserted<Price>) {
    let _ = balance.tx_start();
    let _ = price.valid_start();
    let _ = balance.temporal_pin();
}

fn main() {}
