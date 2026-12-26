use parallax::prelude::*;
use parallax::{BuildError, Time, Uuid};

#[derive(Entity)]
#[parallax(
    namespace = "parallax.compatibility",
    table = "scalar_thing",
    persistence = read_only
)]
pub struct ScalarThing {
    #[parallax(primary_key)]
    pub id: i64,
    pub f32: f32,
    pub f64: f64,
    pub payload: Vec<u8>,
    pub local_time: Time,
    pub external_id: Uuid,
}

pub fn model() -> Result<TypedModel, BuildError> {
    TypedModel::builder().entity::<ScalarThing>().build()
}
