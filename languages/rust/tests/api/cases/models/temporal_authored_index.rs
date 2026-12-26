use parallax::BuildError;
use parallax::prelude::*;

#[derive(Entity)]
#[parallax(
    namespace = "parallax.compatibility",
    table = "handle",
    temporality = transaction_time
)]
#[parallax(index("handle_code", attributes(code), unique))]
#[parallax(index("handle_label", attributes(label)))]
pub struct Handle {
    #[parallax(primary_key)]
    pub id: i64,
    #[parallax(max_length = 32)]
    pub code: String,
    #[parallax(max_length = 64)]
    pub label: String,
}

#[derive(Entity)]
#[parallax(
    namespace = "parallax.compatibility",
    table = "assignment",
    temporality = bitemporal
)]
#[parallax(index("assignment_code", attributes(code), unique))]
#[parallax(index("assignment_label", attributes(label)))]
pub struct Assignment {
    #[parallax(primary_key)]
    pub id: i64,
    #[parallax(max_length = 32)]
    pub code: String,
    #[parallax(max_length = 64)]
    pub label: String,
    pub rate: i64,
}

pub fn model() -> Result<TypedModel, BuildError> {
    TypedModel::builder()
        .entity::<Handle>()
        .entity::<Assignment>()
        .build()
}
