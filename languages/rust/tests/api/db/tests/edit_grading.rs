//! What fails an edit case run on a database: a value that lost an assignment or
//! kept what one replaces, and a source an edit changed.

#[path = "../../cases/registry.rs"]
mod registry;

use std::cell::Cell;
use std::path::Path;
use std::ptr;

use parallax::prelude::*;
use parallax_case_runner::api_calls::{ApiCalls, EntityCalls};
use parallax_case_runner::case::Case;
use parallax_case_runner::perform;
use parallax_fixture_db::provisioner;
use registry::calls::note::members;
use registry::models::note::{self, Mark, Note, NoteDraft};
use serde_json::{Value as Json, json};

/// The observations in which a run of the edit case `id` differs from it, where
/// its Typed calls edit the note by `assign` and read it by `read`.
fn differing(
    id: &str,
    assign: fn(&mut NoteDraft),
    read: impl Fn(&Note) -> Json + 'static,
) -> Vec<String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../..")
        .canonicalize()
        .unwrap();
    let case = Case::identified(&root, id).unwrap();
    let case = case.mirrored_by(note::model().unwrap()).unwrap();
    let notes = EntityCalls::new(
        |ids| Note::filter(|n| n.id.is_in(ids)),
        |_| Err("the case inserts nothing".to_owned()),
        move |draft, _| {
            assign(draft);
            Ok(())
        },
    );
    let calls = ApiCalls::typed()
        .read(|| Note::filter(|n| n.id.eq(1)))
        .objects(notes.members(read));
    let observed = perform::run(&case, &calls.into(), &provisioner()).unwrap();
    match case.grade(&observed) {
        Ok(()) => Vec::new(),
        Err(found) => found
            .iter()
            .map(|found| found.split(": ").next().unwrap().to_owned())
            .collect(),
    }
}

fn mark(kind: &str, weight: Option<i64>) -> Mark {
    let kind = kind.to_owned();
    Mark { kind, weight }
}

/// `m-edit-005` assigns a null body, and `m-edit-009` one mark in place of two.
#[test]
fn a_value_that_lost_an_assignment_or_kept_a_replaced_mark_is_found() {
    const VALUE: [&str; 2] = ["result.members", "result.wire"];
    let unassigned = differing("m-edit-005", |_| {}, members);
    assert_eq!(unassigned, VALUE);
    let assigned = differing("m-edit-005", |note| note.body.set(None), members);
    assert_eq!(assigned, [""; 0]);

    let merged = differing(
        "m-edit-009",
        |note| {
            let kept = [mark("pin", Some(2)), mark("flag", None)];
            note.marks.set(
                kept.into_iter()
                    .chain([mark("x", Some(1))])
                    .collect::<Vec<_>>(),
            );
        },
        members,
    );
    assert_eq!(merged, VALUE);
    let replaced = differing(
        "m-edit-009",
        |note| note.marks.set(vec![mark("x", Some(1))]),
        members,
    );
    assert_eq!(replaced, [""; 0]);
}

/// No public call changes a struct a read published, so the reader stands in for
/// one that did: it answers another title for a struct it has read before.
#[test]
fn a_source_that_reads_otherwise_once_its_edit_is_derived_is_found() {
    let first = Cell::new(ptr::null());
    let changing = move |note: &Note| {
        let mut read = members(note);
        if first.get() == ptr::from_ref(note) {
            read["title"] = json!("changed");
        } else if first.get().is_null() {
            first.set(ptr::from_ref(note));
        }
        read
    };
    let changed = differing("m-edit-006", |_| {}, changing);
    assert_eq!(changed, ["source.unchanged"]);
}
