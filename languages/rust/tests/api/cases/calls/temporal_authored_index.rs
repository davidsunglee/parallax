use parallax::prelude::*;
use parallax::{AsOf, Latest};
use parallax_case_runner::api_calls::{ApiCalls, EntityCalls, TypedCalls};

use super::super::models::temporal_authored_index::Assignment;
use super::instant;

pub fn writes() -> TypedCalls {
    ApiCalls::typed().objects(EntityCalls::new(
        |ids| Assignment::filter(|a| a.id.is_in(ids)),
        |row| {
            Ok(Assignment {
                id: row.get("id")?,
                code: row.get("code")?,
                label: row.get("label")?,
                rate: row.get("rate")?,
            })
        },
        |draft, row| {
            row.assign("code", &mut draft.code)?;
            row.assign("label", &mut draft.label)?;
            row.assign("rate", &mut draft.rate)
        },
    ))
}

pub fn first_valid_in_march() -> TypedCalls {
    writes().read(|| {
        Assignment::filter(|a| a.id.eq(1))
            .valid_time(AsOf(instant("2024-03-01T00:00:00Z")))
            .tx_time(Latest)
    })
}
