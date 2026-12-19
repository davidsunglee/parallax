//! Every shared binding document through the Postgres reader: an accepted one
//! reads as the binding its normalized document spells, and a rejected one is
//! refused with exactly its sidecar's issues. A document for another backend
//! is refused at `backend` alone, and text that is not well-formed is the
//! reader's refusal, which `binding-syntax-invalid` names.

use std::fs;
use std::path::{Path, PathBuf};

use parallax_core::{BindingDocument, BindingPhase, BindingRefusal};
use parallax_postgres::PostgresBinding;
use parallax_yaml_json::{JsonValue, from_value, parse_json, parse_yaml};

const READER: &str = "postgres";

/// An issue as a sidecar spells it: its code, its path and its related paths.
type Issue = (String, Vec<String>, Vec<Vec<String>>);

/// Every binding document under `kind`, beside its sidecar.
fn documents(kind: &str) -> Vec<(PathBuf, PathBuf)> {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../../core/compatibility/bindings")
        .join(kind);
    let mut documents: Vec<(PathBuf, PathBuf)> = fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "yaml" || extension == "json")
                && !path.to_string_lossy().ends_with(".expected.yaml")
        })
        .map(|path| {
            let stem = path.file_stem().unwrap().to_string_lossy().into_owned();
            let sidecar = path.with_file_name(format!("{stem}.expected.yaml"));
            (path, sidecar)
        })
        .collect();
    documents.sort();
    documents
}

fn tree(path: &Path) -> Result<JsonValue, String> {
    let text = fs::read_to_string(path).unwrap();
    if path
        .extension()
        .is_some_and(|extension| extension == "json")
    {
        parse_json(&text).map_err(|error| error.to_string())
    } else {
        parse_yaml(&text).map_err(|error| error.to_string())
    }
}

fn read(document: &JsonValue) -> Result<PostgresBinding, BindingRefusal> {
    PostgresBinding::try_from(from_value::<BindingDocument>(document).unwrap())
}

/// The issues reading the document at `path` reports, the reader's refusal
/// of text that is not well-formed among them.
fn issues(path: &Path) -> Vec<Issue> {
    let Ok(document) = tree(path) else {
        return vec![("binding-syntax-invalid".to_owned(), Vec::new(), Vec::new())];
    };
    let refusal = read(&document).unwrap_err();
    assert_eq!(refusal.phase(), BindingPhase::Definition);
    refusal_issues(&refusal)
}

fn refusal_issues(refusal: &BindingRefusal) -> Vec<Issue> {
    refusal
        .issues()
        .iter()
        .map(|issue| {
            (
                issue.code().to_owned(),
                issue.path().to_vec(),
                issue.related().to_vec(),
            )
        })
        .collect()
}

fn mapping<'v>(value: &'v JsonValue, key: &str) -> &'v JsonValue {
    let JsonValue::Mapping(mapping) = value else {
        panic!("{value:?} is not a mapping");
    };
    mapping.get(key).unwrap_or(&JsonValue::Null)
}

fn strings(value: &JsonValue) -> Vec<String> {
    match value {
        JsonValue::Sequence(items) => items
            .iter()
            .map(|item| match item {
                JsonValue::String(text) => text.clone(),
                other => panic!("{other:?} is not a path segment"),
            })
            .collect(),
        JsonValue::Null => Vec::new(),
        other => panic!("{other:?} is not a path"),
    }
}

/// The issues the sidecar expects, in its own order.
fn expected(sidecar: &JsonValue) -> Vec<Issue> {
    let JsonValue::Sequence(issues) = mapping(sidecar, "issues") else {
        panic!("the sidecar lists no issues");
    };
    issues
        .iter()
        .map(|issue| {
            let JsonValue::String(code) = mapping(issue, "code") else {
                panic!("{issue:?} names no code");
            };
            let related = match mapping(issue, "related") {
                JsonValue::Sequence(paths) => paths.iter().map(strings).collect(),
                _ => Vec::new(),
            };
            (code.clone(), strings(mapping(issue, "path")), related)
        })
        .collect()
}

fn reader(sidecar: &JsonValue) -> &str {
    match mapping(sidecar, "reader") {
        JsonValue::String(reader) => reader,
        other => panic!("the sidecar names no reader: {other:?}"),
    }
}

fn backend_mismatch() -> Vec<Issue> {
    vec![(
        "binding-backend-mismatch".to_owned(),
        vec!["backend".to_owned()],
        Vec::new(),
    )]
}

#[test]
fn every_accepted_document_reads_as_its_normalized_binding() {
    let documents = documents("accepted");
    assert!(!documents.is_empty(), "the corpus holds accepted documents");
    let failures: Vec<String> = documents
        .iter()
        .filter_map(|(path, sidecar)| {
            let sidecar = tree(sidecar).unwrap();
            let document = tree(path).unwrap();
            let matches = if reader(&sidecar) == READER {
                read(&document).is_ok_and(|binding| {
                    read(mapping(&sidecar, "normalized")).as_ref() == Ok(&binding)
                })
            } else {
                read(&document).map_err(|refusal| refusal_issues(&refusal))
                    == Err(backend_mismatch())
            };
            (!matches).then(|| format!("{}: {:?}", path.display(), read(&document)))
        })
        .collect();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn every_rejected_document_is_refused_with_exactly_its_issues() {
    let documents = documents("rejected");
    assert!(!documents.is_empty(), "the corpus holds rejected documents");
    let failures: Vec<String> = documents
        .iter()
        .filter_map(|(path, sidecar)| {
            let sidecar = tree(sidecar).unwrap();
            let actual = issues(path);
            let expected = if reader(&sidecar) == READER {
                expected(&sidecar)
            } else {
                backend_mismatch()
            };
            (actual != expected).then(|| {
                format!(
                    "{}: refused with {actual:?}, expected {expected:?}",
                    path.display()
                )
            })
        })
        .collect();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
