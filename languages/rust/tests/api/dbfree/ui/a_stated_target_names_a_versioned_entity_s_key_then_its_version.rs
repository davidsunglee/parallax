use parallax::Version;
use parallax::prelude::*;

#[derive(Entity)]
#[parallax(table = "wallet")]
pub struct Wallet {
    #[parallax(primary_key)]
    pub id: i64,
    pub balance: i64,
}

#[derive(Entity)]
#[parallax(table = "orders", optimistic_locking(version: i64))]
pub struct Order {
    #[parallax(primary_key)]
    pub id: i64,
}

fn stated(seen: Version) {
    let _ = Wallet::if_version(1, seen);
    let _ = Order::if_version(seen, 1);
}

fn main() {}
