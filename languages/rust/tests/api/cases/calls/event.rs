use parallax::prelude::*;
use parallax_case_runner::api_calls::{ApiCalls, EntityCalls, TypedCalls};

use super::super::models::event::Event;

pub fn writes() -> TypedCalls {
    ApiCalls::typed().objects(EntityCalls::new(
        |ids| Event::filter(|e| e.id.is_in(ids)),
        |row| {
            Ok(Event {
                id: row.get("id")?,
                occurred_at: row.get("occurredAt")?,
            })
        },
        |draft, row| row.assign("occurredAt", &mut draft.occurred_at),
    ))
}
