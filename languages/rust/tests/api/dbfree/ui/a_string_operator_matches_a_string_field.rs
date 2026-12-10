use parallax::prelude::*;

#[derive(Entity)]
#[parallax(table = "wallet")]
pub struct Wallet {
    #[parallax(primary_key)]
    pub id: i64,
    pub balance: i64,
}

fn main() {
    let _ = Wallet::filter(|w| w.balance.starts_with("1"));
    let _ = Wallet::filter(|w| w.balance.ignoring_case().contains("1"));
}
