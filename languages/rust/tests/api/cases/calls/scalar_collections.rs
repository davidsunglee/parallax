use parallax::prelude::*;
use parallax::{Date, Numeric, Time, Uuid};
use parallax_case_runner::api_calls::{ApiCalls, EntityCalls, Row, TypedCalls};

use super::super::models::scalar_collections::{CollectionTwinItem, Detail, Part, PartNote};
use super::{bytes, instant, list};

fn detail(row: &Row) -> Result<Option<Detail>, String> {
    let detail = row.object("detail")?.map(|detail| {
        Ok(Detail {
            labels: list(&detail, "labels")?,
        })
    });
    detail.transpose()
}

fn part(row: &Row) -> Result<Part, String> {
    let note = row.object("note")?.map(|note| {
        Ok::<_, String>(PartNote {
            words: list(&note, "words")?,
        })
    });
    Ok(Part {
        sku: row.get("sku")?,
        marks: list(row, "marks")?,
        note: note.transpose()?,
    })
}

fn parts(row: &Row) -> Result<Vec<Part>, String> {
    row.objects("parts")?.iter().map(part).collect()
}

fn blobs(row: &Row) -> Result<Vec<Vec<u8>>, String> {
    let spelled: Vec<String> = list(row, "blobs")?;
    spelled.iter().map(|blob| bytes(blob)).collect()
}

pub fn writes() -> TypedCalls {
    ApiCalls::typed().objects(EntityCalls::new(
        |ids| CollectionTwinItem::filter(|c| c.id.is_in(ids)),
        |row| {
            Ok(CollectionTwinItem {
                id: row.get("id")?,
                flags: list(row, "flags")?,
                smalls: list(row, "smalls")?,
                counts: list(row, "counts")?,
                ratios: list(row, "ratios")?,
                scores: list(row, "scores")?,
                amounts: list(row, "amounts")?,
                tags: list(row, "tags")?,
                blobs: blobs(row)?,
                days: list(row, "days")?,
                clocks: list(row, "clocks")?,
                instants: list(row, "instants")?,
                tokens: list(row, "tokens")?,
                detail: detail(row)?,
                parts: parts(row)?,
            })
        },
        |draft, row| {
            row.assign("flags", &mut draft.flags)?;
            row.assign("smalls", &mut draft.smalls)?;
            row.assign("counts", &mut draft.counts)?;
            row.assign("ratios", &mut draft.ratios)?;
            row.assign("scores", &mut draft.scores)?;
            row.assign("amounts", &mut draft.amounts)?;
            row.assign("tags", &mut draft.tags)?;
            row.assign("days", &mut draft.days)?;
            row.assign("clocks", &mut draft.clocks)?;
            row.assign("instants", &mut draft.instants)?;
            row.assign("tokens", &mut draft.tokens)?;
            if row.states("blobs") {
                draft.blobs.set(blobs(row)?);
            }
            if row.states("detail") {
                draft.detail.set(detail(row)?);
            }
            if row.states("parts") {
                draft.parts.set(parts(row)?);
            }
            Ok(())
        },
    ))
}

pub fn an_element_of_each_type() -> TypedCalls {
    ApiCalls::typed().read(|| {
        CollectionTwinItem::filter(|c| {
            c.flags
                .any(|e| e.eq(true))
                .and(c.smalls.any(|e| e.eq(3)))
                .and(c.counts.any(|e| e.eq(9_007_199_254_740_993_i64)))
                .and(c.ratios.any(|e| e.eq(0.0_f32)))
                .and(c.scores.any(|e| e.eq(2.5)))
                .and(c.amounts.any(|e| e.eq("7.00".parse::<Numeric>().unwrap())))
                .and(c.tags.any(|e| e.eq("a")))
                .and(c.blobs.any(|e| e.eq(vec![0x0a, 0xff])))
                .and(c.days.any(|e| e.eq("2024-02-29".parse::<Date>().unwrap())))
                .and(
                    c.clocks
                        .any(|e| e.eq("13:05:07.000250".parse::<Time>().unwrap())),
                )
                .and(c.instants.any(|e| e.eq(instant("2024-06-01T10:00:00Z"))))
                .and(c.tokens.any(|e| {
                    e.eq("12345678-1234-5678-1234-567812345678"
                        .parse::<Uuid>()
                        .unwrap())
                }))
        })
    })
}
