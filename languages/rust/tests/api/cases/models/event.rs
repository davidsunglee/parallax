use parallax::prelude::*;
use parallax::{BuildError, Timestamp};

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility", table = "event")]
pub struct Event {
    #[parallax(primary_key)]
    pub id: i64,
    pub occurred_at: Timestamp,
}

pub fn model() -> Result<TypedModel, BuildError> {
    TypedModel::builder().entity::<Event>().build()
}
