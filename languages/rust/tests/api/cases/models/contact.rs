use parallax::prelude::*;
use parallax::{BuildError, Date};

#[derive(ValueObject)]
pub struct Address {
    pub street: String,
    pub city: String,
    pub geo: Geo,
    pub phones: Vec<Phone>,
}

#[derive(ValueObject)]
pub struct Geo {
    pub country: String,
    pub point: Point,
}

#[derive(ValueObject)]
pub struct Point {
    pub lat: f64,
    pub lon: f64,
}

#[derive(ValueObject)]
pub struct Phone {
    pub r#type: Option<String>,
    pub number: Option<String>,
    pub expires: Option<Date>,
}

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility", table = "contact")]
pub struct Contact {
    #[parallax(primary_key)]
    pub id: i64,
    #[parallax(max_length = 64)]
    pub name: String,
    pub address: Option<Address>,
}

pub fn model() -> Result<TypedModel, BuildError> {
    TypedModel::builder().entity::<Contact>().build()
}
