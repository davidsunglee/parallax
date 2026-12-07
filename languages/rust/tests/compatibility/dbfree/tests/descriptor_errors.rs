//! Every syntax- and schema-phase descriptor-error fixture, fed raw to the
//! public ingestion door of its own format.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use parallax_descriptor::{DescriptorError, Format, LoadError, PathSegment};
use parallax_yaml_json::{Document, Mapping};

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../../core/compatibility/descriptor-errors")
}

struct Fixture {
    stem: String,
    sidecar: Mapping,
    format: Format,
    text: String,
}

fn load(sidecar_path: &Path) -> Fixture {
    let name = sidecar_path.file_name().unwrap().to_str().unwrap();
    let stem = name.strip_suffix(".expected.yaml").unwrap().to_owned();
    let Document::Mapping(sidecar) =
        parallax_yaml_json::parse_yaml(&fs::read_to_string(sidecar_path).unwrap()).unwrap()
    else {
        panic!("{stem}: the sidecar is a mapping");
    };
    let documents: Vec<(Format, PathBuf)> = [(Format::Json, "json"), (Format::Yaml, "yaml")]
        .into_iter()
        .map(|(format, extension)| {
            (
                format,
                sidecar_path.with_file_name(format!("{stem}.{extension}")),
            )
        })
        .filter(|(_, path)| path.exists())
        .collect();
    let [(format, path)] = documents.as_slice() else {
        panic!("{stem}: exactly one raw document");
    };
    Fixture {
        text: fs::read_to_string(path).unwrap(),
        format: *format,
        sidecar,
        stem,
    }
}

fn text<'a>(mapping: &'a Mapping, key: &str) -> &'a str {
    match mapping.get(key) {
        Some(Document::String(text)) => text,
        other => panic!("{key} is a string, found {other:?}"),
    }
}

fn expected_violations(sidecar: &Mapping) -> Vec<(Vec<PathSegment>, String)> {
    let Some(Document::Sequence(violations)) = sidecar.get("violations") else {
        panic!("a schema sidecar lists its violations");
    };
    violations
        .iter()
        .map(|violation| {
            let Document::Mapping(violation) = violation else {
                panic!("a violation is a mapping");
            };
            let Some(Document::Sequence(path)) = violation.get("path") else {
                panic!("a violation has a path");
            };
            let path = path
                .iter()
                .map(|segment| match segment {
                    Document::String(name) => PathSegment::Name(name.clone()),
                    Document::Integer(index) => {
                        PathSegment::Index(usize::try_from(index.as_i64().unwrap()).unwrap())
                    }
                    other => panic!("a path segment is a name or an index, found {other:?}"),
                })
                .collect();
            (path, text(violation, "rule").to_owned())
        })
        .collect()
}

/// The mismatch between the fixture and what ingestion reported, if any.
fn judge(fixture: &Fixture, phase: &str) -> Option<String> {
    let result = match fixture.format {
        Format::Json => parallax_descriptor::from_json(&fixture.text),
        Format::Yaml => parallax_descriptor::from_yaml(&fixture.text),
    };
    let error = match result {
        Ok(_) => return Some("the descriptor was accepted".to_owned()),
        Err(LoadError::Model(issues)) => return Some(format!("formation refused it: {issues}")),
        Err(LoadError::Descriptor(error)) => error,
    };
    let code = text(&fixture.sidecar, "code");
    if error.code() != code {
        return Some(format!("code {} is not {code}: {error}", error.code()));
    }
    match (phase, &error) {
        ("syntax", DescriptorError::Syntax(syntax)) => (syntax.format() != fixture.format
            || syntax.line().is_none()
            || syntax.column().is_none())
        .then(|| format!("format or position missing: {syntax}")),
        ("schema", DescriptorError::Schema(violations)) => {
            let reported: Vec<(Vec<PathSegment>, String)> = violations
                .iter()
                .map(|violation| (violation.path().to_vec(), violation.rule().to_owned()))
                .collect();
            let expected = expected_violations(&fixture.sidecar);
            (reported != expected).then(|| format!("violations {reported:?} are not {expected:?}"))
        }
        _ => Some(format!("phase {phase} reported {error}")),
    }
}

#[test]
fn every_syntax_and_schema_fixture_fails_at_its_phase_with_its_violations() {
    let mut sidecars: Vec<PathBuf> = fs::read_dir(fixtures())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.to_str()
                .is_some_and(|path| path.ends_with(".expected.yaml"))
        })
        .collect();
    sidecars.sort();
    let fixtures: Vec<Fixture> = sidecars.iter().map(|path| load(path)).collect();
    let by_phase = fixtures
        .iter()
        .fold(BTreeMap::<&str, usize>::new(), |mut counts, fixture| {
            *counts.entry(text(&fixture.sidecar, "phase")).or_default() += 1;
            counts
        });
    let failures: Vec<String> = fixtures
        .iter()
        .filter(|fixture| matches!(text(&fixture.sidecar, "phase"), "syntax" | "schema"))
        .filter_map(|fixture| {
            judge(fixture, text(&fixture.sidecar, "phase"))
                .map(|failure| format!("{}: {failure}", fixture.stem))
        })
        .collect();
    assert!(
        failures.is_empty(),
        "{} fixtures failed:\n{}",
        failures.len(),
        failures.join("\n")
    );
    assert!(
        by_phase
            .keys()
            .all(|phase| ["syntax", "schema", "value"].contains(phase)),
        "every fixture names a phase of the closed vocabulary: {by_phase:?}"
    );
    assert!(
        by_phase.get("syntax").is_some_and(|count| *count > 0)
            && by_phase.get("schema").is_some_and(|count| *count > 0),
        "the sweep saw both judged phases: {by_phase:?}"
    );
}
