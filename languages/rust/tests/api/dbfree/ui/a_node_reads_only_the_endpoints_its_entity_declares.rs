use parallax::Node;
use parallax::prelude::*;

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

fn seen(wallet: &Node<Wallet>, balance: &Node<Balance>) {
    let _ = wallet.tx_start();
    let _ = wallet.temporal_pin();
    let _ = balance.valid_end();
}

fn main() {}
