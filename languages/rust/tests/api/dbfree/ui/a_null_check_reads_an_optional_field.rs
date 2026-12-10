use parallax::prelude::*;

#[derive(Entity)]
#[parallax(table = "wallet")]
pub struct Wallet {
    #[parallax(primary_key)]
    pub id: i64,
    pub owner: String,
}

fn main() {
    let _ = Wallet::filter(|w| w.owner.is_null());
}
