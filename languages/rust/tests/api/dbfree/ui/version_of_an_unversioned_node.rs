use parallax::Node;
use parallax::prelude::*;

#[derive(Entity)]
#[parallax(table = "wallet")]
pub struct Wallet {
    #[parallax(primary_key)]
    pub id: i64,
    pub balance: i64,
}

fn seen(wallet: &Node<Wallet>) {
    let _ = wallet.version();
}

fn main() {}
