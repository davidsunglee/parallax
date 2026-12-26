use parallax::prelude::*;
use parallax_case_runner::api_calls::{ApiCalls, EntityCalls, Row, TypedCalls};

use super::super::models::writable_scalars::WritableScalar;
use super::bytes;

fn payload(row: &Row) -> Result<Option<Vec<u8>>, String> {
    let spelled: Option<String> = row.get("payload")?;
    spelled.as_deref().map(bytes).transpose()
}

pub fn writes() -> TypedCalls {
    ApiCalls::typed().objects(EntityCalls::new(
        |ids| WritableScalar::filter(|w| w.id.is_in(ids)),
        |row| {
            Ok(WritableScalar {
                id: row.get("id")?,
                f32: row.get("f32")?,
                f64: row.get("f64")?,
                payload: payload(row)?,
                local_time: row.get("localTime")?,
                external_id: row.get("externalId")?,
                amount: row.get("amount")?,
                label: row.get("label")?,
            })
        },
        |draft, row| {
            row.assign("f32", &mut draft.f32)?;
            row.assign("f64", &mut draft.f64)?;
            if row.states("payload") {
                draft.payload.set(payload(row)?);
            }
            row.assign("localTime", &mut draft.local_time)?;
            row.assign("externalId", &mut draft.external_id)?;
            row.assign("amount", &mut draft.amount)?;
            row.assign("label", &mut draft.label)
        },
    ))
}
