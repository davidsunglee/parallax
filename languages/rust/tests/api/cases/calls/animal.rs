use parallax::prelude::*;
use parallax_case_runner::api_calls::{ApiCalls, TypedCalls};

use super::super::models::animal::{Animal, Dog, Pet};

pub fn pets() -> TypedCalls {
    ApiCalls::typed().read(Pet::all)
}

pub fn animals_and_the_dogs_of_each_pet_s_owner() -> TypedCalls {
    ApiCalls::typed()
        .read(|| Animal::all().include_for::<Pet>(|p| p.owner().pets().narrow::<Dog>()))
}
