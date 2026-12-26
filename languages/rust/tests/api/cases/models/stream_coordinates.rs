use parallax::prelude::*;
use parallax::{BuildError, Date, Numeric, Time, Timestamp, Uuid};

#[derive(Entity)]
#[parallax(
    namespace = "parallax.compatibility",
    table = "stream_coordinate",
    persistence = read_only,
    storage(document(column = "coordinates"))
)]
pub struct StreamCoordinate {
    #[parallax(primary_key)]
    pub id: i64,
    pub day: Date,
    pub clock: Time,
    #[parallax(numeric(12, 2))]
    pub amount: Numeric,
    pub payload: Vec<u8>,
    pub token: Uuid,
    pub instant: Timestamp,
    pub f32: f32,
    pub f64: f64,
}

pub fn model() -> Result<TypedModel, BuildError> {
    TypedModel::builder().entity::<StreamCoordinate>().build()
}
