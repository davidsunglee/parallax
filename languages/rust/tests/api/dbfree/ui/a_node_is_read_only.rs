use parallax::prelude::*;
use parallax::{Node, Wire};

#[derive(Entity)]
#[parallax(table = "wallet")]
pub struct Wallet {
    #[parallax(primary_key)]
    pub id: i64,
    pub balance: i64,
}

fn spend(wallet: Node<Wallet>, row: Node<Wire>) {
    wallet.balance = 0;
    let _ = row;
}

fn main() {}
