use parallax::prelude::*;
use parallax::{BuildError, Numeric};

#[derive(ValueObject)]
pub struct Parcel {
    pub sku: String,
    pub qty: i32,
    pub notes: Vec<String>,
}

#[derive(ValueObject)]
pub struct Meta {
    pub labels: Vec<String>,
}

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility", table = "basket")]
#[parallax(many_to_one(owner: Owner, join(owner_id = id)))]
pub struct Basket {
    #[parallax(primary_key)]
    pub id: i64,
    #[parallax(max_length = 32)]
    pub label: String,
    pub owner_id: Option<i64>,
    pub tags: Vec<String>,
    pub scores: Vec<i64>,
    #[parallax(numeric(8, 2))]
    pub prices: Vec<Numeric>,
    pub flags: Vec<bool>,
    pub parcels: Vec<Parcel>,
    pub meta: Option<Meta>,
}

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility", table = "basket_owner")]
#[parallax(many_to_one(manager: Owner, join(manager_id = id)))]
#[parallax(reverse_of(baskets: Basket.owner))]
pub struct Owner {
    #[parallax(primary_key)]
    pub id: i64,
    #[parallax(max_length = 32)]
    pub name: String,
    pub active: Option<bool>,
    pub manager_id: Option<i64>,
    pub tags: Vec<String>,
}

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility", table = "basket_shipment")]
#[parallax(many_to_one(basket: Basket, join(basket_id = id)))]
pub struct Shipment {
    #[parallax(primary_key)]
    pub id: i64,
    pub basket_id: Option<i64>,
}

pub fn model() -> Result<TypedModel, BuildError> {
    TypedModel::builder()
        .entity::<Basket>()
        .entity::<Owner>()
        .entity::<Shipment>()
        .build()
}
