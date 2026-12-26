use parallax::BuildError;
use parallax::prelude::*;

#[derive(ValueObject)]
pub struct Memo {
    pub note: Option<String>,
}

#[derive(Entity)]
#[parallax(
    namespace = "parallax.compatibility",
    table = "kept_span",
    temporality = bitemporal
)]
pub struct KeptSpan {
    #[parallax(primary_key)]
    pub id: i64,
    pub amount: i64,
    #[parallax(max_length = 16)]
    pub label: String,
    pub memo: Option<Memo>,
}

#[derive(Entity)]
#[parallax(
    namespace = "parallax.compatibility",
    table = "kept_log",
    temporality = transaction_time
)]
pub struct KeptLog {
    #[parallax(primary_key)]
    pub id: i64,
    pub amount: i64,
    pub memo: Option<Memo>,
}

pub fn model() -> Result<TypedModel, BuildError> {
    TypedModel::builder()
        .entity::<KeptSpan>()
        .entity::<KeptLog>()
        .build()
}
