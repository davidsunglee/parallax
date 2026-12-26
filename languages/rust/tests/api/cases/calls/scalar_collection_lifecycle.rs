use parallax::prelude::*;
use parallax_case_runner::api_calls::{ApiCalls, EntityCalls, Row, TypedCalls};

use super::super::models::scalar_collection_lifecycle::{
    TagAsset, TagDevice, TagKit, TagLog, TagPhone, TagSaw, TagSpan,
};
use super::{bytes, list};

fn codes(row: &Row) -> Result<Vec<Vec<u8>>, String> {
    let spelled: Vec<String> = list(row, "codes")?;
    spelled.iter().map(|code| bytes(code)).collect()
}

/// The writes of a phone and of a saw, whose collections their ancestors and
/// they declare.
pub fn inherited_writes() -> TypedCalls {
    let phones = EntityCalls::new(
        |ids| TagPhone::filter(|p| p.id.is_in(ids)),
        |row| {
            Ok(TagPhone {
                device: TagDevice {
                    asset: TagAsset {
                        id: row.get("id")?,
                        tags: list(row, "tags")?,
                    },
                    ports: list(row, "ports")?,
                },
                numbers: list(row, "numbers")?,
                codes: codes(row)?,
            })
        },
        |draft, row| {
            row.assign("tags", &mut draft.tags)?;
            row.assign("ports", &mut draft.ports)?;
            row.assign("numbers", &mut draft.numbers)?;
            if row.states("codes") {
                draft.codes.set(codes(row)?);
            }
            Ok(())
        },
    );
    let saws = EntityCalls::new(
        |ids| TagSaw::filter(|s| s.id.is_in(ids)),
        |row| {
            Ok(TagSaw {
                kit: TagKit {
                    id: row.get("id")?,
                    tags: list(row, "tags")?,
                },
                blades: list(row, "blades")?,
            })
        },
        |draft, row| {
            row.assign("tags", &mut draft.tags)?;
            row.assign("blades", &mut draft.blades)
        },
    );
    ApiCalls::typed().objects(phones).objects(saws)
}

pub fn milestone_writes() -> TypedCalls {
    let logs = EntityCalls::new(
        |ids| TagLog::filter(|l| l.id.is_in(ids)),
        |row| {
            Ok(TagLog {
                id: row.get("id")?,
                tags: list(row, "tags")?,
            })
        },
        |draft, row| row.assign("tags", &mut draft.tags),
    );
    let spans = EntityCalls::new(
        |ids| TagSpan::filter(|s| s.id.is_in(ids)),
        |row| {
            Ok(TagSpan {
                id: row.get("id")?,
                amount: row.get("amount")?,
                marks: list(row, "marks")?,
            })
        },
        |draft, row| {
            row.assign("amount", &mut draft.amount)?;
            row.assign("marks", &mut draft.marks)
        },
    );
    ApiCalls::typed().objects(logs).objects(spans)
}
