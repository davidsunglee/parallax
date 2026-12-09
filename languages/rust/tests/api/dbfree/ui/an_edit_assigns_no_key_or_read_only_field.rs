use parallax::prelude::*;
use parallax::Node;

#[derive(Entity)]
#[parallax(table = "wallet")]
pub struct Wallet {
    #[parallax(primary_key)]
    pub id: i64,
    #[parallax(read_only)]
    pub owner: String,
    pub balance: i64,
}

fn edit(wallet: &Node<Wallet>) {
    let _ = wallet.edit(|w| w.id.set(2));
    let _ = wallet.edit(|w| w.owner.set("lin"));
}

fn main() {}
