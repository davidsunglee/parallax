use parallax::BuildError;
use parallax::prelude::*;

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility", table = "traversal_pet")]
#[parallax(strategy = table_per_hierarchy, tag(column = "kind"), variants(Dog, Cat))]
pub struct Pet {
    #[parallax(primary_key)]
    pub id: i64,
    #[parallax(max_length = 32)]
    pub name: String,
}

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility", tag_value = "dog")]
pub struct Dog {
    #[parallax(parent)]
    pub pet: Pet,
    pub bark_volume: Option<i32>,
}

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility", tag_value = "cat")]
pub struct Cat {
    #[parallax(parent)]
    pub pet: Pet,
    pub indoor: Option<bool>,
}

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility")]
#[parallax(strategy = table_per_concrete_subtype, variants(Car, Bike))]
#[parallax(many_to_one(dealer: Dealer, join(dealer_id = id)))]
pub struct Vehicle {
    #[parallax(primary_key)]
    pub id: i64,
    #[parallax(max_length = 32)]
    pub maker: String,
    pub dealer_id: Option<i64>,
}

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility", table = "traversal_car")]
pub struct Car {
    #[parallax(parent)]
    pub vehicle: Vehicle,
    pub seats: Option<i32>,
}

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility", table = "traversal_bike")]
pub struct Bike {
    #[parallax(parent)]
    pub vehicle: Vehicle,
    pub gears: i32,
}

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility", table = "traversal_collar")]
#[parallax(many_to_one(pet: Pet, join(pet_id = id)))]
pub struct Collar {
    #[parallax(primary_key)]
    pub id: i64,
    pub pet_id: Option<i64>,
}

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility", table = "traversal_leash")]
#[parallax(many_to_one(collar: Collar, join(collar_id = id)))]
pub struct Leash {
    #[parallax(primary_key)]
    pub id: i64,
    pub collar_id: Option<i64>,
}

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility", table = "traversal_parking")]
#[parallax(many_to_one(vehicle: Vehicle, join(vehicle_id = id)))]
pub struct Parking {
    #[parallax(primary_key)]
    pub id: i64,
    pub vehicle_id: Option<i64>,
}

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility", table = "traversal_dealer")]
pub struct Dealer {
    #[parallax(primary_key)]
    pub id: i64,
    #[parallax(max_length = 32)]
    pub name: Option<String>,
}

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility", table = "traversal_ticket")]
#[parallax(many_to_one(parking: Parking, join(parking_id = id)))]
pub struct Ticket {
    #[parallax(primary_key)]
    pub id: i64,
    pub parking_id: Option<i64>,
}

pub fn model() -> Result<TypedModel, BuildError> {
    TypedModel::builder()
        .entity::<Pet>()
        .entity::<Dog>()
        .entity::<Cat>()
        .entity::<Vehicle>()
        .entity::<Car>()
        .entity::<Bike>()
        .entity::<Collar>()
        .entity::<Leash>()
        .entity::<Parking>()
        .entity::<Dealer>()
        .entity::<Ticket>()
        .build()
}
