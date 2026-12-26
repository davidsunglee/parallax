use parallax::Date;
use parallax::prelude::*;
use parallax_case_runner::api_calls::{ApiCalls, TypedCalls};

use super::super::models::stream_coordinates::StreamCoordinate;

pub fn of_one_day() -> TypedCalls {
    ApiCalls::typed().read(|| {
        StreamCoordinate::filter(|c| c.day.eq("2026-01-15".parse::<Date>().unwrap()))
            .order_by(|c| c.day.asc())
    })
}
