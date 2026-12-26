use parallax::BuildError;
use parallax::prelude::*;

#[derive(ValueObject)]
pub struct Memo {
    pub note: Option<String>,
}

#[derive(Entity)]
#[parallax(
    namespace = "parallax.compatibility",
    table = "sequence_span",
    temporality = bitemporal
)]
pub struct SequenceSpan {
    #[parallax(primary_key)]
    pub id: i64,
    pub amount: i64,
    #[parallax(max_length = 16)]
    pub label: String,
    pub memo: Option<Memo>,
}

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility", table = "sequence_account")]
#[parallax(optimistic_locking(version: i32))]
pub struct SequenceAccount {
    #[parallax(primary_key)]
    pub id: i64,
    pub balance: i64,
    pub memo: Option<Memo>,
}

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility", table = "sequence_tag")]
pub struct SequenceTag {
    #[parallax(primary_key)]
    pub id: i64,
    pub quantity: i64,
    #[parallax(max_length = 16)]
    pub label: String,
}

pub fn model() -> Result<TypedModel, BuildError> {
    TypedModel::builder()
        .entity::<SequenceSpan>()
        .entity::<SequenceAccount>()
        .entity::<SequenceTag>()
        .build()
}
