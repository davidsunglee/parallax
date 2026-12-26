use parallax::prelude::*;
use parallax::{BuildError, Numeric};

#[derive(Entity, Debug)]
#[parallax(
    namespace = "parallax.compatibility",
    table = "balance",
    temporality = transaction_time
)]
#[parallax(index("balance_acct", attributes(acct_num)))]
pub struct Balance {
    #[parallax(primary_key, column = "bal_id")]
    pub id: i64,
    #[parallax(max_length = 32)]
    pub acct_num: String,
    #[parallax(numeric(18, 2), column = "val")]
    pub value: Numeric,
}

pub fn model() -> Result<TypedModel, BuildError> {
    TypedModel::builder().entity::<Balance>().build()
}
