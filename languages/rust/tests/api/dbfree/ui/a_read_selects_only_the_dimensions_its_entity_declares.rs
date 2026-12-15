use parallax::prelude::*;
use parallax::{AsOf, Latest, TemporalPin, Timestamp};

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

fn read(db: &impl Readable, june: Timestamp, pin: TemporalPin) {
    let _ = db.find(Price::all());
    let _ = db.find(Price::all().tx_time(AsOf(june)));
    let _ = Balance::all().valid_time(Latest);
    let _ = Wallet::all().tx_time(Latest);
    let _ = Wallet::all().at_pin(pin);
    let _ = Price::all().valid_time(AsOf(Latest));
}

fn main() {}
