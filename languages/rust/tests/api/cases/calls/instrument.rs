use parallax::prelude::*;
use parallax_case_runner::api_calls::{ApiCalls, EntityCalls, Row, TypedCalls};

use super::super::models::instrument::{Bond, Instrument, Stock};

fn instrument(row: &Row) -> Result<Instrument, String> {
    Ok(Instrument {
        id: row.get("id")?,
        price: row.get("price")?,
    })
}

/// The writes of the stocks and bonds of one table.
pub fn writes() -> TypedCalls {
    let stocks = EntityCalls::new(
        |ids| Stock::filter(|s| s.id.is_in(ids)),
        |row| {
            Ok(Stock {
                instrument: instrument(row)?,
                ticker: row.get("ticker")?,
            })
        },
        |draft, row| {
            row.assign("price", &mut draft.price)?;
            row.assign("ticker", &mut draft.ticker)
        },
    );
    let bonds = EntityCalls::new(
        |ids| Bond::filter(|b| b.id.is_in(ids)),
        |row| {
            Ok(Bond {
                instrument: instrument(row)?,
                coupon: row.get("coupon")?,
            })
        },
        |draft, row| {
            row.assign("price", &mut draft.price)?;
            row.assign("coupon", &mut draft.coupon)
        },
    );
    ApiCalls::typed().objects(stocks).objects(bonds)
}
