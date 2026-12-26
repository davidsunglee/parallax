use parallax::BuildError;
use parallax::prelude::*;

#[derive(ValueObject)]
pub struct Address {
    pub street: String,
    pub city: Option<String>,
    pub geo: Option<Geo>,
    pub phones: Vec<Phone>,
}

#[derive(ValueObject)]
pub struct Geo {
    pub country: Option<String>,
    pub elevation: Option<f64>,
    pub point: Option<Point>,
}

#[derive(ValueObject)]
pub struct Point {
    pub lat: Option<f64>,
    pub lon: Option<f64>,
}

#[derive(ValueObject)]
pub struct Phone {
    pub r#type: Option<String>,
    pub number: Option<String>,
}

#[derive(ValueObject)]
pub struct DepotAddress {
    pub line: Option<String>,
    pub postcode: Option<String>,
}

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility", table = "customer")]
#[parallax(one_to_many(locations: Location, join(id = customer_id), dependent, order_by(id)))]
#[parallax(one_to_many(depots: Depot, join(id = customer_id), dependent, order_by(id)))]
pub struct Customer {
    #[parallax(primary_key)]
    pub id: i64,
    #[parallax(max_length = 64)]
    pub name: String,
    pub address: Option<Address>,
}

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility", table = "location")]
#[parallax(reverse_of(customer: Customer.locations))]
#[parallax(index("location_customer_id", attributes(customer_id)))]
pub struct Location {
    #[parallax(primary_key)]
    pub id: i64,
    pub customer_id: i64,
    #[parallax(max_length = 64)]
    pub label: String,
    pub address: Option<Address>,
}

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility", table = "depot")]
#[parallax(reverse_of(customer: Customer.depots))]
#[parallax(index("depot_customer_id", attributes(customer_id)))]
pub struct Depot {
    #[parallax(primary_key)]
    pub id: i64,
    pub customer_id: i64,
    #[parallax(max_length = 64)]
    pub label: String,
    pub address: Option<DepotAddress>,
}

pub fn model() -> Result<TypedModel, BuildError> {
    TypedModel::builder()
        .entity::<Customer>()
        .entity::<Location>()
        .entity::<Depot>()
        .build()
}
