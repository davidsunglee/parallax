use parallax::prelude::*;
use parallax_case_runner::api_calls::{ApiCalls, EntityCalls, TypedCalls};

use super::super::models::scalars::ScalarThing;
use super::bytes;

/// The writes of a scalar row, whose entity accepts none.
pub fn writes() -> TypedCalls {
    ApiCalls::typed().objects(EntityCalls::new(
        |ids| ScalarThing::filter(|s| s.id.is_in(ids)),
        |row| {
            Ok(ScalarThing {
                id: row.get("id")?,
                f32: row.get("f32")?,
                f64: row.get("f64")?,
                payload: bytes(&row.get::<String>("payload")?)?,
                local_time: row.get("localTime")?,
                external_id: row.get("externalId")?,
            })
        },
        |_, _| Ok(()),
    ))
}
