use parallax::prelude::*;
use parallax::{BuildError, Numeric, Time, Uuid};

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility", table = "writable_scalars")]
pub struct WritableScalar {
    #[parallax(primary_key)]
    pub id: i64,
    pub f32: Option<f32>,
    pub f64: Option<f64>,
    pub payload: Option<Vec<u8>>,
    pub local_time: Option<Time>,
    pub external_id: Option<Uuid>,
    #[parallax(numeric(18, 4))]
    pub amount: Option<Numeric>,
    #[parallax(max_length = 8)]
    pub label: Option<String>,
}

pub fn model() -> Result<TypedModel, BuildError> {
    TypedModel::builder().entity::<WritableScalar>().build()
}
