use std::collections::BTreeSet;

use super::*;
use crate::violation::Violations;

fn judged(schema: &str, document: &str) -> Vec<(String, &'static str)> {
    let schema = Schema::parse(schema).unwrap();
    let document = parallax_yaml_json::parse_json(document).unwrap();
    Violations::from_unordered(schema.violations(&document)).map_or_else(Vec::new, |violations| {
        violations
            .iter()
            .map(|violation| {
                let path = violation
                    .path()
                    .iter()
                    .map(|segment| match segment {
                        PathSegment::Name(name) => name.clone(),
                        PathSegment::Index(index) => index.to_string(),
                    })
                    .collect::<Vec<_>>()
                    .join("/");
                (path, violation.rule())
            })
            .collect()
    })
}

fn no_violations() -> Vec<(String, &'static str)> {
    Vec::new()
}

fn at_root(rule: &'static str) -> Vec<(String, &'static str)> {
    vec![(String::new(), rule)]
}

fn defect(schema: &str) -> String {
    Schema::parse(schema).err().unwrap().to_string()
}

#[test]
fn the_embedded_schema_parses() {
    assert!(LazyLock::force(&SCHEMA).defs.contains_key("entity"));
}

#[test]
fn a_schema_using_a_keyword_the_evaluator_does_not_evaluate_is_refused() {
    for (schema, message) in [
        (
            r#"{"maxItems": 1}"#,
            "the evaluator does not evaluate \"maxItems\"",
        ),
        (
            r#"{"then": {}}"#,
            "the evaluator does not evaluate \"then\"",
        ),
        (
            r#"{"minContains": 0}"#,
            "the evaluator does not evaluate \"minContains\"",
        ),
        (
            r#"{"properties": {"a": {"$defs": {}}}}"#,
            "the evaluator does not evaluate \"$defs\"",
        ),
    ] {
        assert_eq!(defect(schema), message, "{schema}");
    }
}

#[test]
fn a_keyword_with_a_value_of_the_wrong_shape_is_refused() {
    for (schema, message) in [
        (
            "[",
            "the schema is not JSON: json syntax error at line 1, column 1: EOF while parsing a list",
        ),
        ("true", "true is not a schema object"),
        (r#"{"type": "float"}"#, "type \"float\" is not a JSON type"),
        (r#"{"type": ["string"]}"#, "an array is not a string"),
        (r#"{"enum": "a"}"#, "\"a\" is not an array"),
        (r#"{"pattern": "("}"#, "pattern is not a regex"),
        (r#"{"minimum": "1"}"#, "minimum must be a number"),
        (r#"{"minLength": -1}"#, "-1 is not a non-negative integer"),
        (r#"{"minItems": 1.0}"#, "1 is not a non-negative integer"),
        (r#"{"required": [1]}"#, "1 is not a string"),
        (
            r#"{"additionalProperties": {}}"#,
            "additionalProperties must be a boolean",
        ),
        (
            r#"{"additionalProperties": false, "properties": []}"#,
            "an array is not a schema object",
        ),
        (
            r##"{"$ref": "#/$defs/missing", "$defs": {}}"##,
            "$ref \"#/$defs/missing\" names no definition",
        ),
        (
            r#"{"$ref": "other.json"}"#,
            "$ref \"other.json\" names no definition",
        ),
        (r#"{"$defs": []}"#, "an array is not a schema object"),
        (
            r#"{"$defs": {"a": {"foo": 1}}}"#,
            "the evaluator does not evaluate \"foo\"",
        ),
    ] {
        assert!(
            defect(schema).starts_with(message),
            "{schema}: {}",
            defect(schema)
        );
    }
}

#[test]
fn annotations_are_accepted_and_ignored() {
    let schema = r#"{"$schema": "s", "$id": "i", "title": "t", "description": "d", "$comment": "c", "default": 1, "additionalProperties": true}"#;
    assert_eq!(judged(schema, r#"{"anything": 1}"#), no_violations());
}

#[test]
fn type_follows_draft_2020_12_including_integral_floats() {
    let integer = r#"{"type": "integer"}"#;
    for document in ["1", "-1.0", "1e2"] {
        assert_eq!(judged(integer, document), no_violations(), "{document}");
    }
    for document in ["1.5", "\"1\"", "true", "null"] {
        assert_eq!(judged(integer, document), at_root("type"), "{document}");
    }
    for (name, admitted, refused) in [
        ("number", "1.5", "\"1\""),
        ("number", "2", "null"),
        ("null", "null", "0"),
        ("boolean", "false", "0"),
        ("object", "{}", "[]"),
        ("array", "[]", "{}"),
        ("string", "\"\"", "1"),
    ] {
        let schema = format!(r#"{{"type": "{name}"}}"#);
        assert_eq!(
            judged(&schema, admitted),
            no_violations(),
            "{name} {admitted}"
        );
        assert_eq!(
            judged(&schema, refused),
            at_root("type"),
            "{name} {refused}"
        );
    }
}

#[test]
fn const_and_enum_use_json_schema_equality() {
    let one = r#"{"const": 1}"#;
    assert_eq!(judged(one, "1.0"), no_violations());
    assert_eq!(judged(one, "true"), at_root("const"));
    assert_eq!(judged(one, "\"1\""), at_root("const"));
    let nested = r#"{"const": {"a": [1, "x"], "b": null}}"#;
    assert_eq!(
        judged(nested, r#"{"b": null, "a": [1.0, "x"]}"#),
        no_violations()
    );
    for document in [
        r#"{"a": [1, "x"]}"#,
        r#"{"a": [1, "x"], "c": null}"#,
        r#"{"a": [1], "b": null}"#,
        r#"{"a": [2, "x"], "b": null}"#,
    ] {
        assert_eq!(judged(nested, document), at_root("const"), "{document}");
    }
    let words = r#"{"enum": ["read-write", "read-only"]}"#;
    assert_eq!(judged(words, "\"read-only\""), no_violations());
    assert_eq!(judged(words, "\"writable\""), at_root("enum"));
}

#[test]
fn pattern_is_an_unanchored_unicode_search_over_strings_only() {
    assert_eq!(judged(r#"{"pattern": "b"}"#, "\"abc\""), no_violations());
    assert_eq!(judged(r#"{"pattern": "b"}"#, "\"xyz\""), at_root("pattern"));
    assert_eq!(judged(r#"{"pattern": "b"}"#, "5"), no_violations());
    let no_space = r#"{"pattern": "^[^.\\s]+$"}"#;
    assert_eq!(judged(no_space, "\"a\u{2003}b\""), at_root("pattern"));
    assert_eq!(judged(no_space, "\"ab\""), no_violations());
}

#[test]
fn min_length_counts_characters() {
    let schema = r#"{"minLength": 2}"#;
    assert_eq!(judged(schema, "\"é\""), at_root("minLength"));
    assert_eq!(judged(schema, "\"éé\""), no_violations());
    assert_eq!(judged(schema, "1"), no_violations());
}

#[test]
fn minimum_compares_numbers_by_value() {
    let schema = r#"{"minimum": 1}"#;
    for document in ["1", "1.0", "1.5", "\"0\""] {
        assert_eq!(judged(schema, document), no_violations(), "{document}");
    }
    for document in ["0", "0.5", "-9223372036854775808"] {
        assert_eq!(judged(schema, document), at_root("minimum"), "{document}");
    }
    assert_eq!(judged(r#"{"minimum": 1.5}"#, "1"), at_root("minimum"));
}

#[test]
fn required_reports_once_at_the_object_however_many_members_are_missing() {
    let schema = r#"{"required": ["name", "table", "attributes"]}"#;
    assert_eq!(judged(schema, "{}"), at_root("required"));
    assert_eq!(
        judged(schema, r#"{"name": 1, "table": 2, "attributes": 3}"#),
        no_violations()
    );
    assert_eq!(judged(schema, "[]"), no_violations());
}

#[test]
fn closed_properties_report_at_the_object_that_owns_the_key_set() {
    let schema = r#"{"properties": {"document": {}}, "additionalProperties": false}"#;
    assert_eq!(
        judged(schema, r#"{"columns": {}}"#),
        at_root("additionalProperties")
    );
    assert_eq!(judged(schema, r#"{"document": {}}"#), no_violations());
    assert_eq!(
        judged(r#"{"additionalProperties": false}"#, r#"{"a": 1}"#),
        at_root("additionalProperties")
    );
    assert_eq!(
        judged(r#"{"additionalProperties": false}"#, "[1]"),
        no_violations()
    );
}

#[test]
fn min_items_counts_array_items() {
    let schema = r#"{"minItems": 1}"#;
    assert_eq!(judged(schema, "[]"), at_root("minItems"));
    assert_eq!(judged(schema, "[0]"), no_violations());
    assert_eq!(judged(schema, "{}"), no_violations());
}

#[test]
fn contains_reports_the_bound_that_failed() {
    let flag = r#"{"const": true}"#;
    let plain = format!(r#"{{"contains": {flag}}}"#);
    assert_eq!(judged(&plain, "[false]"), at_root("contains"));
    assert_eq!(judged(&plain, "[false, true]"), no_violations());
    assert_eq!(judged(&plain, "{}"), no_violations());
    let at_least_two = format!(r#"{{"contains": {flag}, "minContains": 2}}"#);
    assert_eq!(judged(&at_least_two, "[true]"), at_root("minContains"));
    assert_eq!(judged(&at_least_two, "[]"), at_root("contains"));
    let at_most_one = format!(r#"{{"contains": {flag}, "minContains": 0, "maxContains": 1}}"#);
    assert_eq!(judged(&at_most_one, "[]"), no_violations());
    assert_eq!(judged(&at_most_one, "[true, false]"), no_violations());
    assert_eq!(judged(&at_most_one, "[true, true]"), at_root("maxContains"));
}

#[test]
fn properties_and_items_report_at_the_member_and_the_index() {
    let schema = r#"{"properties": {"attributes": {"items": {"properties": {"nullable": {"type": "boolean"}}}}}}"#;
    assert_eq!(
        judged(
            schema,
            r#"{"attributes": [{"nullable": true}, {"nullable": "maybe"}]}"#
        ),
        [("attributes/1/nullable".to_owned(), "type")]
    );
    assert_eq!(
        judged(schema, r#"{"attributes": {"nullable": "maybe"}}"#),
        no_violations()
    );
    assert_eq!(judged(schema, r#"[{"attributes": 1}]"#), no_violations());
}

#[test]
fn all_of_conditionals_and_references_are_transparent() {
    let schema = r##"{
        "allOf": [{"$ref": "#/$defs/named"}, {"properties": {"name": {"minLength": 3}}}],
        "if": {"required": ["role"]},
        "then": {"required": ["parent"]},
        "else": {"properties": {"name": {"pattern": "^[A-Z]"}}},
        "$defs": {"named": {"required": ["name"]}}
    }"##;
    assert_eq!(
        judged(schema, r#"{"name": "ab"}"#),
        [
            ("name".to_owned(), "minLength"),
            ("name".to_owned(), "pattern")
        ]
    );
    assert_eq!(judged(schema, r#"{"role": "root"}"#), at_root("required"));
    assert_eq!(
        judged(schema, r#"{"role": "root", "parent": "x", "name": "abc"}"#),
        no_violations()
    );
    assert_eq!(judged(r#"{"if": {"const": 1}}"#, "2"), no_violations());
}

#[test]
fn branching_keywords_collapse_to_one_violation_at_their_location() {
    let any = r#"{"properties": {"v": {"anyOf": [{"required": ["a"]}, {"required": ["b"]}]}}}"#;
    assert_eq!(judged(any, r#"{"v": {}}"#), [("v".to_owned(), "anyOf")]);
    assert_eq!(judged(any, r#"{"v": {"b": 1}}"#), no_violations());
    let one = r#"{"oneOf": [{"required": ["entity"]}, {"required": ["entities"]}]}"#;
    assert_eq!(judged(one, "{}"), at_root("oneOf"));
    assert_eq!(
        judged(one, r#"{"entity": 1, "entities": 2}"#),
        at_root("oneOf")
    );
    assert_eq!(judged(one, r#"{"entity": 1}"#), no_violations());
    let not = r#"{"not": {"const": "json"}}"#;
    assert_eq!(judged(not, "\"json\""), at_root("not"));
    assert_eq!(judged(not, "\"int64\""), no_violations());
}

#[test]
fn the_whole_document_is_judged_without_stopping_at_the_first_violation() {
    let schema = r#"{
        "type": "object",
        "properties": {"a": {"type": "string"}, "b": {"items": {"minimum": 0}}},
        "required": ["c"]
    }"#;
    assert_eq!(
        judged(schema, r#"{"b": [-1, 0, -2], "a": 1}"#),
        [
            (String::new(), "required"),
            ("a".to_owned(), "type"),
            ("b/0".to_owned(), "minimum"),
            ("b/2".to_owned(), "minimum"),
        ]
    );
}

/// Every accepted corpus model, by file name.
fn corpus() -> Vec<(String, Document)> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../core/compatibility/models");
    let mut paths: Vec<std::path::PathBuf> = std::fs::read_dir(root)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    paths.sort();
    paths
        .iter()
        .map(|path| {
            let text = std::fs::read_to_string(path).unwrap();
            (
                path.file_name().unwrap().to_string_lossy().into_owned(),
                parallax_yaml_json::parse_yaml(&text).unwrap(),
            )
        })
        .collect()
}

/// The schema path of a subschema and the name of a property it declares.
type Site = (String, String);

/// Every property the schema declares, outside the subschemas that only test
/// a value: `not`, an `if` condition, and `contains`.
fn declared_properties(schema: &Schema) -> BTreeSet<Site> {
    let mut sites = BTreeSet::new();
    declared(&schema.root, "#", &mut sites);
    for (name, node) in &schema.defs {
        declared(node, &format!("#/$defs/{name}"), &mut sites);
    }
    sites
}

fn declared(node: &Node, at: &str, sites: &mut BTreeSet<Site>) {
    for applicator in &node.applicators {
        match applicator {
            Applicator::Properties(properties) => {
                for (name, child) in properties {
                    sites.insert((at.to_owned(), name.clone()));
                    declared(child, &format!("{at}/properties/{name}"), sites);
                }
            }
            Applicator::Items(child) => declared(child, &format!("{at}/items"), sites),
            Applicator::AllOf(nodes) | Applicator::AnyOf(nodes) | Applicator::OneOf(nodes) => {
                for (index, child) in nodes.iter().enumerate() {
                    declared(
                        child,
                        &format!("{at}/{}/{index}", applicator_name(applicator)),
                        sites,
                    );
                }
            }
            Applicator::Conditional {
                then, otherwise, ..
            } => {
                for (branch, child) in [("then", then), ("else", otherwise)] {
                    if let Some(child) = child {
                        declared(child, &format!("{at}/{branch}"), sites);
                    }
                }
            }
            Applicator::Ref(_) | Applicator::Not(_) => {}
        }
    }
}

fn applicator_name(applicator: &Applicator) -> &'static str {
    match applicator {
        Applicator::AnyOf(_) => "anyOf",
        Applicator::OneOf(_) => "oneOf",
        _ => "allOf",
    }
}

/// The declared properties a document holds, following the subschemas that
/// apply to it.
fn exercised(schema: &Schema, node: &Node, at: &str, value: &Document, sites: &mut BTreeSet<Site>) {
    for applicator in &node.applicators {
        match (applicator, value) {
            (Applicator::Properties(properties), Document::Mapping(mapping)) => {
                for (name, child) in properties {
                    if let Some(member) = mapping.get(name) {
                        sites.insert((at.to_owned(), name.clone()));
                        exercised(
                            schema,
                            child,
                            &format!("{at}/properties/{name}"),
                            member,
                            sites,
                        );
                    }
                }
            }
            (Applicator::Items(child), Document::Sequence(items)) => {
                for item in items {
                    exercised(schema, child, &format!("{at}/items"), item, sites);
                }
            }
            (Applicator::AllOf(nodes) | Applicator::AnyOf(nodes) | Applicator::OneOf(nodes), _) => {
                for (index, child) in nodes.iter().enumerate() {
                    if matches!(applicator, Applicator::AllOf(_)) || schema.valid(child, value) {
                        let at = format!("{at}/{}/{index}", applicator_name(applicator));
                        exercised(schema, child, &at, value, sites);
                    }
                }
            }
            (
                Applicator::Conditional {
                    condition,
                    then,
                    otherwise,
                },
                _,
            ) => {
                let (branch, child) = if schema.valid(condition, value) {
                    ("then", then)
                } else {
                    ("else", otherwise)
                };
                if let Some(child) = child {
                    exercised(schema, child, &format!("{at}/{branch}"), value, sites);
                }
            }
            (Applicator::Ref(name), _) => {
                exercised(
                    schema,
                    &schema.defs[name],
                    &format!("#/$defs/{name}"),
                    value,
                    sites,
                );
            }
            _ => {}
        }
    }
}

/// The path of every object member the document holds.
fn members(value: &Document, path: &[PathSegment], found: &mut Vec<Vec<PathSegment>>) {
    match value {
        Document::Mapping(mapping) => {
            for (key, member) in mapping.iter() {
                let path = child(path, PathSegment::Name(key.to_owned()));
                members(member, &path, found);
                found.push(path);
            }
        }
        Document::Sequence(items) => {
            for (index, item) in items.iter().enumerate() {
                members(item, &child(path, PathSegment::Index(index)), found);
            }
        }
        _ => {}
    }
}

fn spelled(path: &[PathSegment]) -> String {
    path.iter()
        .map(|segment| match segment {
            PathSegment::Name(name) => name.clone(),
            PathSegment::Index(index) => index.to_string(),
        })
        .collect::<Vec<_>>()
        .join("/")
}

#[test]
fn ingestion_reads_every_member_and_the_corpus_holds_every_declared_property() {
    let documents = corpus();
    let mut unread = Vec::new();
    let mut held = BTreeSet::new();
    for (name, document) in &documents {
        assert!(
            SCHEMA.violations(document).is_empty(),
            "{name} is schema-valid"
        );
        let (read, found) = crate::element::reading::found(|| {
            crate::entity::read_all(&crate::element::Element::root(document))
        });
        assert!(read.is_ok(), "{name} reads");
        let mut present = Vec::new();
        members(document, &[], &mut present);
        unread.extend(
            present
                .iter()
                .filter(|path| !found.contains(*path))
                .map(|path| format!("{name}: {}", spelled(path))),
        );
        exercised(&SCHEMA, &SCHEMA.root, "#", document, &mut held);
    }
    assert!(
        unread.is_empty(),
        "members ingestion never read:\n{}",
        unread.join("\n")
    );
    let missing: Vec<String> = declared_properties(&SCHEMA)
        .difference(&held)
        .map(|(at, name)| format!("{at}: {name}"))
        .collect();
    assert!(
        missing.is_empty(),
        "properties no document holds:\n{}",
        missing.join("\n")
    );
}
