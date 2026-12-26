use parallax::prelude::*;
use parallax::{BuildError, Date, Numeric, Time, Timestamp, Uuid};

#[derive(ValueObject)]
pub struct Profile {
    pub flag: Option<bool>,
    pub small: Option<i32>,
    pub big: Option<i64>,
    pub ratio: Option<f32>,
    pub measure: Option<f64>,
    pub text: Option<String>,
    #[parallax(numeric(12, 2))]
    pub amount: Option<Numeric>,
    pub blob: Option<Vec<u8>>,
    pub day: Option<Date>,
    pub clock: Option<Time>,
    pub instant: Option<Timestamp>,
    pub token: Option<Uuid>,
    pub origin: Option<Origin>,
    pub entries: Vec<Entry>,
}

#[derive(ValueObject)]
pub struct Origin {
    pub city: Option<String>,
    pub since: Option<Date>,
}

#[derive(ValueObject)]
pub struct Entry {
    pub kind: Option<String>,
    pub active: Option<bool>,
    #[parallax(numeric(12, 2))]
    pub price: Option<Numeric>,
    pub issued: Option<Date>,
}

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility", table = "sample")]
pub struct Sample {
    #[parallax(primary_key)]
    pub id: i64,
    #[parallax(max_length = 64)]
    pub label: String,
    pub profile: Option<Profile>,
}

pub fn model() -> Result<TypedModel, BuildError> {
    TypedModel::builder().entity::<Sample>().build()
}
