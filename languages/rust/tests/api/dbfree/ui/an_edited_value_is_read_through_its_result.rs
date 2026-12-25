use parallax::prelude::*;
use parallax::{Edited, Node};

#[derive(Entity)]
#[parallax(table = "wallet")]
pub struct Wallet {
    #[parallax(primary_key)]
    pub id: i64,
    pub amount: i64,
}

fn amount(wallet: &Node<Wallet>) -> i64 {
    let edited: Edited<Wallet> = wallet.edit(|w| w.amount.set(1));
    edited.amount
}

fn main() {}
