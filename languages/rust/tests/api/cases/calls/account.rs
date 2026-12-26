use parallax::prelude::*;
use parallax_case_runner::api_calls::{ApiCalls, TypedCalls};

use super::super::models::account::Account;

pub fn second_account() -> TypedCalls {
    ApiCalls::typed().read(|| Account::filter(|a| a.id.eq(2)))
}
