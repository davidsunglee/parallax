use parallax::prelude::*;
use parallax::{BuildError, Date, Numeric, Time, Timestamp, Uuid};

#[derive(ValueObject)]
pub struct Detail {
    pub labels: Vec<String>,
}

#[derive(ValueObject)]
pub struct Part {
    pub sku: String,
    pub marks: Vec<i32>,
    pub note: Option<PartNote>,
}

#[derive(ValueObject)]
pub struct PartNote {
    pub words: Vec<String>,
}

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility", table = "collection_twin")]
pub struct CollectionTwinItem {
    #[parallax(primary_key)]
    pub id: i64,
    pub flags: Vec<bool>,
    pub smalls: Vec<i32>,
    pub counts: Vec<i64>,
    pub ratios: Vec<f32>,
    pub scores: Vec<f64>,
    #[parallax(numeric(12, 2))]
    pub amounts: Vec<Numeric>,
    pub tags: Vec<String>,
    pub blobs: Vec<Vec<u8>>,
    pub days: Vec<Date>,
    pub clocks: Vec<Time>,
    pub instants: Vec<Timestamp>,
    pub tokens: Vec<Uuid>,
    pub detail: Option<Detail>,
    pub parts: Vec<Part>,
}

pub fn model() -> Result<TypedModel, BuildError> {
    TypedModel::builder().entity::<CollectionTwinItem>().build()
}
