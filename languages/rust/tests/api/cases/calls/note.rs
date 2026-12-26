use parallax::prelude::*;
use parallax_case_runner::api_calls::{ApiCalls, EntityCalls, Row, TypedCalls};
use serde_json::{Value as Json, json};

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

/// Every field of `note`, one with no value as null.
pub fn members(note: &Note) -> Json {
    let tag = note.tag.as_ref();
    let marks = note.marks.iter();
    json!({
        "id": note.id,
        "title": note.title,
        "body": note.body,
        "tag": tag.map(|tag| json!({ "label": tag.label, "weight": tag.weight })),
        "marks": marks
            .map(|mark| json!({ "kind": mark.kind, "weight": mark.weight }))
            .collect::<Vec<_>>(),
    })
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
        .objects(notes.members(members))
}
