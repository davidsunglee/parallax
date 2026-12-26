use parallax::prelude::*;
use parallax::{BuildError, Numeric};

#[derive(Entity, Debug)]
#[parallax(
    namespace = "parallax.compatibility",
    table = "account",
    optimistic_locking(version: i32)
)]
#[parallax(index("account_owner", attributes(owner)))]
pub struct Account {
    #[parallax(primary_key)]
    pub id: i64,
    #[parallax(max_length = 64)]
    pub owner: String,
    #[parallax(numeric(18, 2))]
    pub balance: Numeric,
}

pub fn model() -> Result<TypedModel, BuildError> {
    TypedModel::builder().entity::<Account>().build()
}
