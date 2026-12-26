use parallax::prelude::*;
use parallax_case_runner::api_calls::{ApiCalls, EntityCalls, TypedCalls};

use super::super::models::pass::Pass;

/// The writes of a pass's rows, whose keys are allocated ahead of them.
pub fn writes() -> TypedCalls {
    let passes = EntityCalls::new(
        |ids| Pass::filter(|p| p.id.is_in(ids)),
        |row| {
            Ok(Pass {
                id: row.get("id")?,
                holder: row.get("holder")?,
            })
        },
        |draft, row| row.assign("holder", &mut draft.holder),
    );
    ApiCalls::typed().objects(passes.allocating())
}
