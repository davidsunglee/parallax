use parallax::prelude::*;
use parallax_case_runner::api_calls::{ApiCalls, EntityCalls, Row, TypedCalls};

use super::super::models::scalars::ScalarThing;

/// The writes of a scalar row, whose entity accepts none.
pub fn writes() -> TypedCalls {
    ApiCalls::typed().objects(EntityCalls::new(
        |ids| ScalarThing::filter(|s| s.id.is_in(ids)),
        |row| {
            Ok(ScalarThing {
                id: row.get("id")?,
                f32: row.get("f32")?,
                f64: row.get("f64")?,
                payload: payload(row)?,
                local_time: row.get("localTime")?,
                external_id: row.get("externalId")?,
            })
        },
        |_, _| Ok(()),
    ))
}

/// The bytes a row spells in hexadecimal.
fn payload(row: &Row) -> Result<Vec<u8>, String> {
    let spelled: String = row.get("payload")?;
    (0..spelled.len())
        .step_by(2)
        .map(|at| {
            spelled
                .get(at..at + 2)
                .and_then(|byte| u8::from_str_radix(byte, 16).ok())
                .ok_or_else(|| format!("{spelled:?} spells no bytes"))
        })
        .collect()
}
