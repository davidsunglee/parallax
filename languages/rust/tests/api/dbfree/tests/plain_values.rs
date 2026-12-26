//! Struct update, by which an application derives a constructed object or a value
//! object from another, with no call of Parallax.

#[path = "../../cases/registry.rs"]
mod registry;

use registry::models::note::{Mark, Note, Tag};

#[test]
fn struct_update_derives_a_plain_entity_or_value_object() {
    let tag = Tag {
        label: "a".to_owned(),
        weight: None,
    };
    let source = Note {
        id: 1,
        title: "alpha".to_owned(),
        body: Some("first".to_owned()),
        tag: Some(tag.clone()),
        marks: vec![Mark {
            kind: "pin".to_owned(),
            weight: Some(2),
        }],
    };
    let without_body = Note {
        body: None,
        ..source.clone()
    };
    assert_eq!((&*without_body.title, &without_body.body), ("alpha", &None));
    assert_eq!(without_body.marks[0].kind, "pin");
    assert_eq!(source.body.as_deref(), Some("first"));

    let weighed = Tag {
        weight: Some(1),
        ..tag.clone()
    };
    assert_eq!((&*weighed.label, weighed.weight), ("a", Some(1)));
    assert_eq!(tag.weight, None);
}
