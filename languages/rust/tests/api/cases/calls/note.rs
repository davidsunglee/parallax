use std::borrow::Cow;

use parallax::prelude::*;
use parallax_case_runner::api_calls::{ApiCalls, EntityCalls, Row, TypedCalls};

use super::super::models::note::{Mark, Note, Tag};

fn tag(row: &Row) -> Result<Option<Tag>, String> {
    let tag = row.object("tag")?.map(|tag| {
        Ok(Tag {
            label: tag.get("label")?,
            weight: tag.get("weight")?,
        })
    });
    tag.transpose()
}

fn marks(row: &Row) -> Result<Vec<Mark>, String> {
    let marks = row.objects("marks")?.into_iter().map(|mark| {
        Ok(Mark {
            kind: mark.get("kind")?,
            weight: mark.get("weight")?,
        })
    });
    marks.collect()
}

pub fn first_note() -> TypedCalls {
    let notes = EntityCalls::new(
        |ids| Note::filter(|n| n.id.is_in(ids)),
        |row| {
            Ok(Note {
                id: row.get("id")?,
                title: row.get("title")?,
                body: row.get("body")?,
                tag: tag(row)?,
                marks: marks(row)?,
            })
        },
        |draft, row| {
            row.assign("title", &mut draft.title)?;
            row.assign("body", &mut draft.body)?;
            if row.states("tag") {
                draft.tag.set(tag(row)?);
            }
            if row.states("marks") {
                draft.marks.set(marks(row)?);
            }
            Ok(())
        },
    );
    ApiCalls::typed()
        .read(|| Note::filter(|n| n.id.eq(1)))
        .objects(notes.members(|note| Cow::Borrowed(note)))
}
