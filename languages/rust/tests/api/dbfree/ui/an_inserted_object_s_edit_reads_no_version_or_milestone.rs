use parallax::prelude::*;
use parallax::{EditSource, Inserted, Node, Representation};

#[derive(Entity)]
#[parallax(table = "wallet", optimistic_locking(version: i64))]
pub struct Wallet {
    #[parallax(primary_key)]
    pub id: i64,
    pub amount: i64,
}

#[derive(Entity)]
#[parallax(table = "balance", temporality = transaction_time)]
pub struct Balance {
    #[parallax(primary_key)]
    pub id: i64,
    pub amount: i64,
}

fn seen(wallet: &Inserted<Wallet>, balance: &Inserted<Balance>) {
    let _ = wallet.edit(|w| w.amount.set(1)).source().version();
    let _ = balance.edit(|b| b.amount.set(1)).source().tx_start();
}

fn node<R: Representation, O: EditSource<R>>(source: &O) -> &Node<R> {
    source.node()
}

fn owned<R: Representation, O: EditSource<R>>(source: O) -> Node<R> {
    source.into_node()
}

fn main() {}
