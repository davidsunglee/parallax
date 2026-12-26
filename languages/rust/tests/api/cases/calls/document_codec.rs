use parallax::prelude::*;
use parallax::{Date, Numeric};
use parallax_case_runner::api_calls::{ApiCalls, EntityCalls, Row, TypedCalls};

use super::super::models::document_codec::{Entry, Origin, Profile, Sample};
use super::bytes;

fn entry(row: &Row) -> Result<Entry, String> {
    Ok(Entry {
        kind: row.get("kind")?,
        active: row.get("active")?,
        price: row.get("price")?,
        issued: row.get("issued")?,
    })
}

fn profile(row: &Row) -> Result<Option<Profile>, String> {
    let Some(row) = row.object("profile")? else {
        return Ok(None);
    };
    let origin = row.object("origin")?.map(|row| {
        Ok::<_, String>(Origin {
            city: row.get("city")?,
            since: row.get("since")?,
        })
    });
    let blob: Option<String> = row.get("blob")?;
    let entries = row.objects("entries")?;
    Ok(Some(Profile {
        flag: row.get("flag")?,
        small: row.get("small")?,
        big: row.get("big")?,
        ratio: row.get("ratio")?,
        measure: row.get("measure")?,
        text: row.get("text")?,
        amount: row.get("amount")?,
        blob: blob.as_deref().map(bytes).transpose()?,
        day: row.get("day")?,
        clock: row.get("clock")?,
        instant: row.get("instant")?,
        token: row.get("token")?,
        origin: origin.transpose()?,
        entries: entries.iter().map(entry).collect::<Result<_, _>>()?,
    }))
}

pub fn writes() -> TypedCalls {
    ApiCalls::typed().objects(EntityCalls::new(
        |ids| Sample::filter(|s| s.id.is_in(ids)),
        |row| {
            Ok(Sample {
                id: row.get("id")?,
                label: row.get("label")?,
                profile: profile(row)?,
            })
        },
        |draft, row| {
            row.assign("label", &mut draft.label)?;
            if row.states("profile") {
                draft.profile.set(profile(row)?);
            }
            Ok(())
        },
    ))
}

pub fn over_a_ratio() -> TypedCalls {
    ApiCalls::typed().read(|| Sample::filter(|s| s.profile.ratio.gt(2.0_f32)))
}

pub fn over_an_amount() -> TypedCalls {
    ApiCalls::typed()
        .read(|| Sample::filter(|s| s.profile.amount.gt("9.50".parse::<Numeric>().unwrap())))
}

pub fn after_a_day() -> TypedCalls {
    ApiCalls::typed()
        .read(|| Sample::filter(|s| s.profile.day.gt("2025-12-31".parse::<Date>().unwrap())))
}
