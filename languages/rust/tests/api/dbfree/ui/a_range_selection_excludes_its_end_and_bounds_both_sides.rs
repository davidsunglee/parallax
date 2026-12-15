use parallax::prelude::*;
use parallax::Timestamp;

#[derive(Entity)]
#[parallax(table = "balance", temporality = transaction_time)]
pub struct Balance {
    #[parallax(primary_key)]
    pub id: i64,
}

fn read(january: Timestamp, june: Timestamp) {
    let _ = Balance::all().tx_time(january..june);
    let _ = Balance::all().tx_time(january..=june);
    let _ = Balance::all().tx_time(january..);
    let _ = Balance::all().tx_time(..june);
}

fn main() {}
