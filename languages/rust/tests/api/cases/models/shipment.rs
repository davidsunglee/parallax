use parallax::BuildError;
use parallax::prelude::*;

#[derive(ValueObject)]
pub struct Destination {
    pub street: String,
    pub city: String,
}

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility", table = "shipment")]
pub struct Shipment {
    #[parallax(primary_key)]
    pub id: i64,
    #[parallax(max_length = 64)]
    pub name: String,
    pub destination: Destination,
}

pub fn model() -> Result<TypedModel, BuildError> {
    TypedModel::builder().entity::<Shipment>().build()
}
