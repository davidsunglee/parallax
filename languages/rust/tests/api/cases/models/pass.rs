use parallax::BuildError;
use parallax::prelude::*;

#[derive(Entity, Debug)]
#[parallax(namespace = "parallax.compatibility", table = "pass")]
pub struct Pass {
    #[parallax(
        primary_key,
        key_sequence("pass_ids", batch_size = 3, initial_value = 100, increment_size = 10)
    )]
    pub id: i64,
    #[parallax(max_length = 64)]
    pub holder: String,
}

pub fn model() -> Result<TypedModel, BuildError> {
    TypedModel::builder().entity::<Pass>().build()
}
