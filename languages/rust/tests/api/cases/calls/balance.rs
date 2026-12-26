use parallax::prelude::*;
use parallax::{AsOf, History};
use parallax_case_runner::api_calls::{ApiCalls, EntityCalls, TypedCalls};

use super::super::models::balance::Balance;
use super::instant;

/// The writes of a balance's rows.
pub fn writes() -> TypedCalls {
    ApiCalls::typed().objects(EntityCalls::new(
        |ids| Balance::filter(|b| b.id.is_in(ids)),
        |row| {
            Ok(Balance {
                id: row.get("id")?,
                acct_num: row.get("acctNum")?,
                value: row.get("value")?,
            })
        },
        |draft, row| {
            row.assign("acctNum", &mut draft.acct_num)?;
            row.assign("value", &mut draft.value)
        },
    ))
}

/// A boundary's reads and amendments of the second balance.
pub fn boundary() -> TypedCalls {
    writes().read(|| Balance::filter(|b| b.id.eq(2)))
}

pub fn first_as_of_march() -> TypedCalls {
    writes().read(|| Balance::filter(|b| b.id.eq(1)).tx_time(AsOf(instant("2024-03-01T00:00:00Z"))))
}

pub fn history_of_the_first() -> TypedCalls {
    ApiCalls::typed().read(|| Balance::filter(|b| b.id.eq(1)).tx_time(History))
}

pub fn known_in_late_june() -> TypedCalls {
    ApiCalls::typed().read(|| {
        Balance::all().tx_time(instant("2024-06-15T00:00:00Z")..instant("2024-07-01T00:00:00Z"))
    })
}
