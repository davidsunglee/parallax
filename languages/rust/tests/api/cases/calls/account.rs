use parallax::Numeric;
use parallax::prelude::*;
use parallax_case_runner::api_calls::{ApiCalls, EntityCalls, TypedCalls};

use super::super::models::account::Account;

/// The writes of an account's rows.
pub fn writes() -> TypedCalls {
    ApiCalls::typed().objects(EntityCalls::new(
        |ids| Account::filter(|a| a.id.is_in(ids)),
        |row| {
            Ok(Account {
                id: row.get("id")?,
                owner: row.get("owner")?,
                balance: row.get("balance")?,
            })
        },
        |draft, row| {
            row.assign("owner", &mut draft.owner)?;
            row.assign("balance", &mut draft.balance)
        },
    ))
}

pub fn first_account() -> TypedCalls {
    writes().read(|| Account::filter(|a| a.id.eq(1)))
}

pub fn second_account() -> TypedCalls {
    ApiCalls::typed().read(|| Account::filter(|a| a.id.eq(2)))
}

/// A boundary's reads and amendments of the second account.
pub fn boundary() -> TypedCalls {
    writes().read(|| Account::filter(|a| a.id.eq(2)))
}

pub fn first_and_second_account() -> TypedCalls {
    let account = |id: i64| move || Account::filter(|a| a.id.eq(id));
    writes().read_step(0, account(1)).read_step(2, account(2))
}

pub fn fifth_account() -> TypedCalls {
    writes().read(|| Account::filter(|a| a.id.eq(5)))
}

pub fn two_accounts_then_the_small_ones() -> TypedCalls {
    let account = |id: i64| move || Account::filter(|a| a.id.eq(id));
    writes()
        .read_step(0, account(1))
        .read_step(1, account(3))
        .read_step(3, || {
            Account::filter(|a| a.balance.lt("50.00".parse::<Numeric>().unwrap()))
        })
}
