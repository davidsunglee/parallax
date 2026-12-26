use parallax::prelude::*;
use parallax_case_runner::api_calls::{ApiCalls, TypedCalls};

use super::super::models::predicate_traversal::{Car, Parking};

pub fn holding_a_car() -> TypedCalls {
    ApiCalls::typed().read(|| Parking::filter(|p| p.vehicle().is_a::<Car>()))
}

pub fn holding_a_car_of_more_than_two_seats() -> TypedCalls {
    ApiCalls::typed().read(|| {
        Parking::filter(|p| {
            p.vehicle()
                .exists_where(|v| v.is_a_where::<Car>(|c| c.seats.gt(2)))
        })
    })
}
