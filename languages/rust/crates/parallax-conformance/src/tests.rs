use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};

use parallax_descriptor::DescriptorError;
use parallax_yaml_json::{Float, parse_json, parse_yaml};

use super::*;

const SLICES: &str = r#"
```json
{"capabilities": {"modules": ["m-a"], "dialects": ["postgres"], "caseShapes": ["read"],
  "caseTags": {"include": ["slice-other-1"]}, "commands": ["run"], "provisioning": "external-url"}}
```

```json
{"capabilities": {"modules": ["m-a", "m-b", "m-c"], "dialects": ["postgres"],
  "caseShapes": ["read", "rejected"], "caseTags": {"include": ["slice-s-1"], "exclude": ["slow"]},
  "commands": ["describe", "compile", "run"], "provisioning": "self-managed"}}
```
"#;

fn binding(unclaimed: &str) -> String {
    format!("```language-binding\n{{\"slice\": \"slice-s-1\"{unclaimed}}}\n```\n")
}

fn claim(unclaimed: &str) -> Result<Claim, ClaimError> {
    Claim::effective(SLICES, &binding(unclaimed))
}

#[test]
fn each_unclaimed_module_leaves_the_canonical_claim_and_each_feature_tag_joins_its_exclusions() {
    let claim = claim(r#", "unclaimed": ["m-b", "flaky", "slow"]"#).unwrap();

    assert_eq!(claim.modules, ["m-a", "m-c"]);
    assert_eq!(claim.include, ["slice-s-1"]);
    assert_eq!(claim.exclude, ["slow", "flaky"]);
    assert_eq!(claim.case_shapes, ["read", "rejected"]);
    assert_eq!(claim.commands, ["describe", "compile", "run"]);
    assert_eq!(claim.provisioning, "self-managed");
}

#[test]
fn a_binding_without_an_unclaimed_list_claims_the_canonical_claim() {
    let claim = claim("").unwrap();

    assert_eq!(claim.modules, ["m-a", "m-b", "m-c"]);
    assert_eq!(claim.exclude, ["slow"]);
}

#[test]
fn a_page_without_exactly_one_claim_yields_none() {
    let errors = [
        Claim::effective(SLICES, "no manifest"),
        Claim::effective(SLICES, &binding("").repeat(2)),
        Claim::effective(SLICES, &binding("").replace("slice-s-1", "slice-t-1")),
        Claim::effective("```json\n[]\n```\n", &binding("")),
        Claim::effective("```json\n{\n```\n", &binding("")),
        Claim::effective(SLICES, &binding(r#", "unclaimed": "m-b""#)),
        Claim::effective(SLICES, &binding(r#", "unclaimed": [1]"#)),
        Claim::effective(
            &SLICES.replace(r#""provisioning": "self-managed""#, r#""provisioning": 1"#),
            &binding(""),
        ),
        Claim::effective(
            &SLICES.replace(
                r#""caseTags": {"include": ["slice-s-1"], "exclude": ["slow"]}"#,
                r#""caseTags": []"#,
            ),
            &binding(""),
        ),
    ];

    for error in errors {
        assert_ne!(error.unwrap_err().to_string(), "");
    }
}

/// A directory of its own beneath the system's temporary directory.
fn scratch(name: &str) -> PathBuf {
    let directory = std::env::temp_dir().join(format!(
        "parallax-conformance-{name}-{}",
        std::process::id()
    ));
    fs::create_dir_all(&directory).unwrap();
    directory.canonicalize().unwrap()
}

fn adapter(root: &Path, unclaimed: &str) -> Adapter {
    Adapter {
        root: root.to_path_buf(),
        claim: claim(unclaimed).unwrap(),
        provisioner: None,
    }
}

/// The case file `name` beneath the corpus directory of the checkout `root`.
fn case(root: &Path, name: &str, text: &str) -> PathBuf {
    let path = root.join("core/compatibility/cases").join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, text).unwrap();
    path
}

fn diagnostic_code(envelope: &Envelope) -> String {
    let json = envelope.to_json();
    let start = json.find("\"code\": \"").unwrap() + "\"code\": \"".len();
    json[start..].split('"').next().unwrap().to_owned()
}

#[test]
fn a_case_command_names_the_first_claim_filter_it_fails() {
    let root = scratch("filters");
    let adapter = adapter(&root, r#", "unclaimed": ["m-c", "flaky"]"#);
    let rejected = |tags: &str| format!("shape: rejected\ntags: [{tags}]\nwhen:\n  model: {{}}\n");
    let cases = [
        (
            "evolution.yaml",
            "shape: evolution\ntags: [m-c]\n".to_owned(),
            "unsupported-case-shape",
        ),
        (
            "module.yaml",
            rejected("slice-s-1, m-a, m-c"),
            "unsupported-module",
        ),
        ("include.yaml", rejected("m-a"), "unsupported-case-tag"),
        (
            "exclude.yaml",
            rejected("slice-s-1, m-a, flaky"),
            "unsupported-case-tag",
        ),
    ];

    for (name, text, code) in cases {
        let path = case(&root, name, &text);
        let run = adapter.run(&path, "pg-full").unwrap();
        assert_eq!(
            (run.exit_code(), diagnostic_code(&run)),
            (10, code.to_owned()),
            "{name}"
        );
    }
    let claimed = case(&root, "claimed.yaml", &rejected("slice-s-1, m-a"));
    let unclaimed_dialect = adapter.compile(&claimed, "mariadb").unwrap();
    assert_eq!(diagnostic_code(&unclaimed_dialect), "unsupported-dialect");
    let unclaimed_command = Adapter {
        claim: Claim {
            commands: vec!["describe".to_owned()],
            ..adapter.claim.clone()
        },
        root: root.clone(),
        provisioner: None,
    }
    .run(&claimed, "pg-full")
    .unwrap();
    assert_eq!(diagnostic_code(&unclaimed_command), "unsupported-command");
}

#[test]
fn a_claimed_case_that_cannot_be_diagnosed_or_run_is_an_error() {
    let root = scratch("errors");
    let adapter = adapter(&root, "");
    let accepted = case(
        &root,
        "accepted.yaml",
        "shape: rejected\ntags: [slice-s-1, m-a]\nwhen:\n  model:\n    entity:\n      name: Tag\n      table: tags\n      attributes: [{ name: id, type: int64, primaryKey: true }]\n",
    );
    let query = case(
        &root,
        "query.yaml",
        "shape: rejected\ntags: [slice-s-1, m-a]\nwhen:\n  objectQuery: {}\n",
    );
    let read = case(&root, "read.yaml", "shape: read\ntags: [slice-s-1, m-a]\n");

    for (path, code) in [
        (&accepted, "run-failed"),
        (&query, "run-failed"),
        (&read, "run-failed"),
    ] {
        let run = adapter.run(path, "pg-full").unwrap();
        assert_eq!(
            (run.exit_code(), diagnostic_code(&run)),
            (1, code.to_owned())
        );
    }
    let compiled = adapter.compile(&read, "postgres").unwrap();
    assert_eq!(
        (compiled.exit_code(), diagnostic_code(&compiled)),
        (1, "compile-failed".to_owned())
    );
}

#[test]
fn a_case_file_the_adapter_cannot_read_is_refused() {
    let root = scratch("unreadable");
    let adapter = adapter(&root, "");
    for (name, text) in [
        ("list.yaml", "[]\n"),
        ("syntax.yaml", "shape: [\n"),
        ("shape.yaml", "shape: 1\n"),
        ("tags.yaml", "shape: read\ntags: m-a\n"),
        ("tag.yaml", "shape: read\ntags: [1]\n"),
        ("when.yaml", "shape: read\nwhen: []\n"),
    ] {
        let path = case(&root, name, text);
        assert!(
            adapter
                .compile(&path, "postgres")
                .unwrap_err()
                .to_string()
                .contains(name)
        );
    }
}

#[test]
fn a_case_is_echoed_by_its_path_beneath_the_corpus() {
    let root = scratch("nested");
    let path = case(
        &root,
        "nested/case.yaml",
        "shape: rejected\ntags: [slice-s-1, m-a]\nwhen:\n  model: {}\n",
    );

    let compiled = adapter(&root, "").compile(&path, "postgres").unwrap();

    assert!(
        compiled
            .to_json()
            .contains(r#""case": "core/compatibility/cases/nested/case.yaml""#)
    );
}

#[test]
fn a_case_outside_the_corpus_is_refused() {
    let root = scratch("outside");
    let elsewhere = scratch("elsewhere");
    let text = "shape: rejected\ntags: [slice-s-1, m-a]\nwhen:\n  model: {}\n";
    let adapter = adapter(&root, "");

    for path in [case(&elsewhere, "case.yaml", text), {
        let beside = root.join("case.yaml");
        fs::write(&beside, text).unwrap();
        beside
    }] {
        let error = adapter.compile(&path, "postgres").unwrap_err();
        assert!(
            error
                .to_string()
                .contains("not beneath core/compatibility/cases"),
            "{error}"
        );
    }
}

#[test]
fn a_case_without_a_yaml_suffix_is_refused() {
    let root = scratch("suffix");
    let text = "shape: rejected\ntags: [slice-s-1, m-a]\nwhen:\n  model: {}\n";
    let adapter = adapter(&root, "");

    for name in ["case.yaml.bak", "upper.YAML", ".yaml"] {
        let error = adapter
            .compile(&case(&root, name, text), "postgres")
            .unwrap_err();
        assert!(
            error.to_string().contains("not a `.yaml` or `.yml` file"),
            "{name}: {error}"
        );
    }
    for name in ["case.yaml", "case.yml"] {
        assert!(
            adapter
                .compile(&case(&root, name, text), "postgres")
                .is_ok(),
            "{name}"
        );
    }
}

#[test]
fn an_m_prefixed_tag_outside_the_module_grammar_is_a_feature_tag() {
    let root = scratch("feature");
    let adapter = adapter(&root, "");
    let compile = |name: &str, tags: &str| {
        let text =
            format!("shape: rejected\ntags: [slice-s-1, m-a, {tags}]\nwhen:\n  model: {{}}\n");
        let compiled = adapter
            .compile(&case(&root, name, &text), "postgres")
            .unwrap();
        (compiled.exit_code(), diagnostic_code(&compiled))
    };

    for (name, tag) in [
        ("underscore.yaml", "m-preview_v2"),
        ("upper.yaml", "m-Preview"),
        ("trailing.yaml", "m-preview-"),
        ("bare.yaml", "m-"),
    ] {
        assert_eq!(
            compile(name, tag),
            (11, "compile-run-only".to_owned()),
            "{tag}"
        );
    }
    assert_eq!(
        compile("module.yaml", "m-preview-2"),
        (10, "unsupported-module".to_owned())
    );
}

const TPCS_ROOT_WITH_TABLE: &str = "\
entities:
  - name: CardPayment
    table: cards
    inheritance: { role: concrete-subtype, parent: Payment }
  - name: Payment
    table: payments
    attributes:
      - { name: id, type: int64, primaryKey: true }
    inheritance: { strategy: table-per-concrete-subtype, role: root }
";

const TPCS_ROOT_WITH_TABLE_JSON: &str = r#"{"entity": {"name": "Payment", "table": "payments",
  "attributes": [{"name": "id", "type": "int64", "primaryKey": true}],
  "inheritance": {"strategy": "table-per-concrete-subtype", "role": "root"}}}"#;

fn rule(model: &str) -> &'static str {
    rejected_rule(&parse_yaml(model).unwrap()).unwrap()
}

fn undiagnosed(model: &str) -> Undiagnosed {
    rejected_rule(&parse_yaml(model).unwrap()).unwrap_err()
}

#[test]
fn a_schema_valid_model_is_diagnosed_by_formation() {
    assert_eq!(
        rule(
            "entities:\n  - { name: Tag, table: tags, attributes: [{ name: code, type: string }] }\n"
        ),
        "metamodel-primary-key-missing"
    );
    let accepted = undiagnosed(
        "entities:\n  - { name: Tag, table: tags, attributes: [{ name: code, type: string, primaryKey: true }] }\n",
    );
    assert!(matches!(accepted, Undiagnosed::Accepted));
    assert_eq!(accepted.to_string(), "formation accepted the model");
    assert!(accepted.source().is_none());
}

#[test]
fn a_model_with_more_than_one_issue_has_no_single_rule() {
    let model = parse_yaml(
        "entities:\n  - { name: A, table: a, attributes: [{ name: code, type: string }] }\n  - { name: B, table: b, attributes: [{ name: code, type: string }] }\n",
    ).unwrap();
    let error = rejected_model(&model).unwrap_err();
    assert!(
        error.contains("unsupported formation issue code: metamodel-primary-key-missing"),
        "{error}"
    );
    let several = rejected_rule(&model).unwrap_err();
    let Undiagnosed::Several(issues) = &several else {
        panic!("{several:?}");
    };
    assert_eq!(issues.iter().count(), 2);
    assert_eq!(several.to_string(), issues.to_string());
    assert!(several.source().is_some());
}

#[test]
fn a_run_reports_every_issue_even_when_the_case_expects_one_rule() {
    let root = scratch("model-issues");
    let path = case(
        &root,
        "issues.yaml",
        "\
shape: rejected
tags: [slice-s-1, m-a]
when:
  model:
    entities:
      - name: B
        table: b
        attributes: [{name: id, type: int64, primaryKey: true}]
        relationships: [{name: toA, reverseOf: A.toB}]
      - name: A
        table: a
        attributes: [{name: id, type: int64, primaryKey: true}]
        relationships: [{name: toB, reverseOf: B.toA}]
then:
  rejectedRule: relationship-reverse-cycle
",
    );
    let run = adapter(&root, "").run(&path, "pg-full").unwrap();
    assert_eq!(run.exit_code(), 0);
    let JsonValue::Mapping(envelope) = parse_json(&run.to_json()).unwrap() else {
        panic!()
    };
    let expected = parse_yaml(
        "\
rejectedIssues:
  - {code: relationship-reverse-cycle, location: {relationship: A.toB}, related: [{relationship: B.toA}]}
  - {code: relationship-reverse-cycle, location: {relationship: B.toA}, related: [{relationship: A.toB}]}
databaseCalls: 0
",
    )
    .unwrap();
    assert_eq!(envelope.get("observations"), Some(&expected));
}

#[test]
fn an_admitted_family_shape_is_diagnosed_by_its_family_rule_in_either_format() {
    assert_eq!(
        rule(TPCS_ROOT_WITH_TABLE),
        "inheritance-tpcs-abstract-table-forbidden"
    );
    // Alone, the root also has no concrete subtype, so formation answers
    // with two issues and the violation stays the schema's.
    assert!(matches!(
        rejected_rule(&parse_json(TPCS_ROOT_WITH_TABLE_JSON).unwrap()),
        Err(Undiagnosed::Descriptor(DescriptorError::Schema(_)))
    ));
    let json = TPCS_ROOT_WITH_TABLE_JSON.replace(
        r#"{"entity": {"#,
        r#"{"entities": [{"name": "CardPayment", "table": "cards", "inheritance": {"role": "concrete-subtype", "parent": "Payment"}}, {"#,
    ).replace("}}}", "}}]}");
    assert_eq!(
        rejected_rule(&parse_json(&json).unwrap()).unwrap(),
        "inheritance-tpcs-abstract-table-forbidden"
    );
}

#[test]
fn declaring_persistence_on_a_subtype_is_diagnosed_even_when_it_differs_from_the_root() {
    assert_eq!(
        rule(
            "\
entities:
  - name: Payment
    table: payments
    attributes: [{ name: id, type: int64, primaryKey: true }]
    inheritance: { strategy: table-per-hierarchy, role: root, tag: { column: kind } }
  - name: CardPayment
    persistence: read-only
    inheritance: { role: concrete-subtype, parent: Payment, tagValue: card }
"
        ),
        "inheritance-persistence-not-root-owned"
    );
}

#[test]
fn a_violation_outside_the_admitted_shapes_stays_a_schema_error() {
    for model in [
        // A violation of no entity.
        "entities: []\n",
        // A violation inside an entity's members.
        "entities:\n  - { name: Tag, table: tags, attributes: [{ name: code, type: text }] }\n",
        // An entity-level rule no family shape produces.
        "entities:\n  - { name: Tag, table: tags, attributes: [{ name: code, type: string, primaryKey: true }], persistence: sometimes }\n",
        // An entity key the schema does not know.
        "entities:\n  - { name: Tag, table: tags, colour: red, attributes: [{ name: code, type: string, primaryKey: true }] }\n",
        // An inheritance block missing its role.
        "entities:\n  - { name: Tag, table: tags, attributes: [{ name: code, type: string, primaryKey: true }], inheritance: { strategy: table-per-concrete-subtype } }\n",
        // An entity missing its attributes, which is no family rule.
        "entities:\n  - { name: Tag, table: tags }\n",
        // Two violations.
        "entities:\n  - { name: Tag, attributes: [{ name: code, type: string }] }\n  - { name: Tab, attributes: [{ name: code, type: string }] }\n",
        // A repeated persistence beside a table the strategy forbids.
        "\
entities:
  - name: Payment
    table: payments
    attributes: [{ name: id, type: int64, primaryKey: true }]
    inheritance: { strategy: table-per-hierarchy, role: root, tag: { column: kind } }
  - name: CardPayment
    table: cards
    persistence: read-only
    inheritance: { role: concrete-subtype, parent: Payment, tagValue: card }
",
    ] {
        let reason = undiagnosed(model);
        let Undiagnosed::Descriptor(error @ DescriptorError::Schema(_)) = &reason else {
            panic!("{model}: {reason:?}");
        };
        assert_eq!(reason.to_string(), error.to_string());
        assert!(reason.source().is_some());
    }
}

#[test]
fn a_model_its_values_refuse_is_not_diagnosed() {
    let value = undiagnosed(
        "entities:\n  - { name: Tag, table: tags, attributes: [{ name: code, type: 'numeric(2,5)' }] }\n",
    );
    assert!(
        matches!(value, Undiagnosed::Descriptor(DescriptorError::Value(_))),
        "{value:?}"
    );
}

#[test]
fn a_stored_cell_reads_back_as_its_canonical_literal() {
    use parallax::NeutralType;
    use parallax_yaml_json::JsonValue;

    let string = |text: &str| JsonValue::String(text.to_owned());
    for (declared, text, literal) in [
        (
            NeutralType::Float32,
            "1.5",
            JsonValue::Float(Float::from(1.5)),
        ),
        (
            NeutralType::Float32,
            "1.1",
            JsonValue::Float(Float::from(1.1)),
        ),
        (
            NeutralType::Float64,
            "0.1",
            JsonValue::Float(Float::from(0.1)),
        ),
        (
            NeutralType::Timestamp,
            "2024-01-05T12:34:56.100000Z",
            string("2024-01-05T12:34:56.100000Z"),
        ),
        (
            NeutralType::Time,
            "12:34:56.100000",
            string("12:34:56.100000"),
        ),
        (NeutralType::Time, "12:34:56.000000", string("12:34:56")),
        (NeutralType::Timestamp, "infinity", string("infinity")),
    ] {
        assert_eq!(wire::stored(declared, Some(text)), Some(literal), "{text}");
    }
    assert_eq!(wire::stored(NeutralType::Int64, Some("infinity")), None);
}

#[test]
fn an_axis_end_reads_as_a_bound_and_every_other_instant_as_a_value() {
    use parallax::{TemporalBound, Timestamp, Value};
    use parallax_yaml_json::JsonValue;

    let model = parallax_descriptor::from_yaml(
        "entity:\n  name: Balance\n  namespace: parallax.compatibility\n  table: balance\n  temporality: transaction-time\n  attributes:\n    - { name: id, type: int64, primaryKey: true }\n    - { name: openedAt, type: timestamp }\n",
    )
    .unwrap();
    let entity = model.entities().next().unwrap();
    let cell = |name: &str, literal: &str| {
        wire::cell(
            entity,
            entity.attribute(name).unwrap(),
            &JsonValue::String(literal.to_owned()),
        )
    };
    let instant: Timestamp = "2024-01-01T00:00:00Z".parse().unwrap();

    assert_eq!(
        cell("txEnd", "infinity"),
        Some(wire::Cell::End(TemporalBound::Infinity))
    );
    assert_eq!(
        cell("txEnd", "2024-01-01T00:00:00.000000Z"),
        Some(wire::Cell::End(TemporalBound::At(instant)))
    );
    assert_eq!(
        cell("txStart", "2024-01-01T00:00:00.000000Z"),
        Some(wire::Cell::Value(Value::Timestamp(instant)))
    );
    assert_eq!(cell("txStart", "infinity"), None);
    assert_eq!(cell("openedAt", "infinity"), None);
    assert_eq!(
        wire::cell(entity, entity.attribute("txEnd").unwrap(), &JsonValue::Null),
        Some(wire::Cell::Value(Value::Null))
    );
    assert_eq!(
        wire::Cell::End(TemporalBound::Infinity).literal(),
        JsonValue::String("infinity".to_owned())
    );
}

#[test]
fn a_rejected_query_is_answered_by_the_rule_refusing_it_before_any_statement() {
    let root = scratch("queries");
    let adapter = adapter(&root, "");
    fs::create_dir_all(root.join("core/compatibility/models")).unwrap();
    fs::create_dir_all(root.join("core/compatibility/bindings")).unwrap();
    fs::write(
        root.join("core/compatibility/models/tags.yaml"),
        "entities:\n  - name: Tag\n    table: tags\n    attributes:\n      - { name: id, type: int64, primaryKey: true }\n",
    )
    .unwrap();
    fs::write(
        root.join("core/compatibility/bindings/default.yaml"),
        "postgres: { format_version: 1, backend: postgres, default: { schema: px } }\n",
    )
    .unwrap();
    let rejected = |name: &str, predicate: &str| {
        case(
            &root,
            name,
            &format!(
                "shape: rejected\ntags: [slice-s-1, m-a]\nmodel: models/tags.yaml\nwhen:\n  objectQuery:\n    target: Tag\n    predicate: {predicate}\n"
            ),
        )
    };
    let inverted = rejected(
        "inverted.yaml",
        "{ between: { path: Tag.id, lower: 5, upper: 4 } }",
    );
    let admitted = rejected("admitted.yaml", "{ eq: { path: Tag.id, value: 5 } }");

    let refused = adapter.run(&inverted, "pg-full").unwrap();
    assert_eq!(refused.exit_code(), 0);
    assert!(
        refused.to_json().contains("between-bounds-inverted"),
        "{}",
        refused.to_json()
    );
    let run = adapter.run(&admitted, "pg-full").unwrap();
    assert_eq!(
        (run.exit_code(), diagnostic_code(&run)),
        (1, "run-failed".to_owned())
    );
    assert!(run.to_json().contains("presented 1 statement(s)"));
}

#[test]
fn a_rejected_write_is_answered_by_the_rule_refusing_it_before_any_statement() {
    let root = scratch("writes");
    let adapter = adapter(&root, "");
    fs::create_dir_all(root.join("core/compatibility/models")).unwrap();
    fs::create_dir_all(root.join("core/compatibility/bindings")).unwrap();
    fs::write(
        root.join("core/compatibility/models/payments.yaml"),
        "entities:\n  - name: Payment\n    table: payment\n    inheritance: { role: root, strategy: table-per-hierarchy, tag: { column: kind } }\n    attributes:\n      - { name: id, type: int64, primaryKey: true }\n      - { name: amount, type: 'numeric(18,2)', nullable: true }\n  - name: Card\n    inheritance: { role: concrete-subtype, parent: Payment, tagValue: card }\n    attributes:\n      - { name: network, type: string, maxLength: 16, nullable: true }\n  - name: Cash\n    inheritance: { role: concrete-subtype, parent: Payment, tagValue: cash }\n    attributes:\n      - { name: tendered, type: 'numeric(18,2)', nullable: true }\n",
    )
    .unwrap();
    fs::write(
        root.join("core/compatibility/bindings/default.yaml"),
        "postgres: { format_version: 1, backend: postgres, default: { schema: px } }\n",
    )
    .unwrap();
    let rejected = |name: &str, write: &str| {
        case(
            &root,
            name,
            &format!(
                "shape: rejected\ntags: [slice-s-1, m-a]\nmodel: models/payments.yaml\nwhen:\n  write: {write}\nthen:\n  rejectedRule: subtype-write-sibling-attribute\n"
            ),
        )
    };
    let sibling = rejected(
        "sibling.yaml",
        "{ mutation: amend, entity: Card, row: { id: 10, tendered: 25.00 } }",
    );
    let admitted_amend = rejected(
        "admitted-amend.yaml",
        "{ mutation: amend, entity: Card, row: { id: 10, network: visa } }",
    );
    let admitted_insert = rejected(
        "admitted-insert.yaml",
        "{ mutation: insert, entity: Card, row: { id: 10, network: visa } }",
    );

    let refused = adapter.run(&sibling, "pg-full").unwrap();
    assert_eq!(refused.exit_code(), 0, "{}", refused.to_json());
    for observed in [
        r#""rejectedRule": "subtype-write-sibling-attribute""#,
        r#""databaseCalls": 0"#,
    ] {
        assert!(
            refused.to_json().contains(observed),
            "{}",
            refused.to_json()
        );
    }
    for (admitted, presented) in [(admitted_amend, 0), (admitted_insert, 1)] {
        let run = adapter.run(&admitted, "pg-full").unwrap();
        assert_eq!(
            (run.exit_code(), diagnostic_code(&run)),
            (1, "run-failed".to_owned())
        );
        assert!(
            run.to_json()
                .contains(&format!("presented {presented} statement(s)")),
            "{}",
            run.to_json()
        );
    }
}

#[test]
fn a_page_window_reads_any_count_the_page_api_accepts() {
    let window = |size: &str, offset: &str| {
        lanes::window(&parse_json(&format!(r#"{{"size": {size}, "offset": {offset}}}"#)).unwrap())
    };
    let most = usize::MAX.to_string();
    let beyond = (u128::from(u64::MAX) + 1).to_string();

    assert_eq!(window(&most, &most), Ok((usize::MAX, usize::MAX)));
    assert_eq!(window("3", "0"), Ok((3, 0)));
    assert!(window(&beyond, "0").is_err());
    assert!(window("3", "-1").is_err());
}

#[test]
fn a_whole_read_partitions_milestones_at_each_change_of_pin_and_a_window_groups_them_by_rank() {
    use lanes::{Delivery, MilestonePin, milestone_graphs};
    let instant = |spelled: &str| spelled.parse::<parallax::Timestamp>().unwrap();
    let pin = |valid: Option<&str>, tx: &str| MilestonePin {
        valid: valid.map(instant),
        tx: instant(tx),
    };
    let (early, late) = (
        pin(None, "2024-01-01T00:00:00Z"),
        pin(None, "2024-06-01T00:00:00Z"),
    );
    let root = |id: i64| JsonValue::Integer(id.into());
    let delivered = || {
        vec![
            (early, root(1)),
            (late, root(1)),
            (early, root(2)),
            (late, root(2)),
        ]
    };
    assert_eq!(
        milestone_graphs(Delivery::Whole, delivered()),
        [
            (early, vec![root(1)]),
            (late, vec![root(1)]),
            (early, vec![root(2)]),
            (late, vec![root(2)]),
        ]
    );
    for windowed in [Delivery::Page { size: 1, offset: 0 }, Delivery::Stream(1)] {
        assert_eq!(
            milestone_graphs(windowed, delivered()),
            [
                (early, vec![root(1), root(2)]),
                (late, vec![root(1), root(2)]),
            ]
        );
    }
    let (valid_first, tx_first) = (
        pin(Some("2023-01-01T00:00:00Z"), "2025-01-01T00:00:00Z"),
        pin(Some("2023-06-01T00:00:00Z"), "2024-01-01T00:00:00Z"),
    );
    assert_eq!(
        milestone_graphs(
            Delivery::Stream(1),
            vec![(tx_first, root(1)), (valid_first, root(2))]
        ),
        [(valid_first, vec![root(2)]), (tx_first, vec![root(1)])],
        "Valid Time ranks a milestone before Transaction Time"
    );
}

#[test]
fn run_leaves_a_choreography_to_the_rounds_lane_and_replay_answers_it() {
    let root = scratch("choreography");
    let claimed = adapter(&root, "");
    let adapter = Adapter {
        claim: Claim {
            case_shapes: vec!["error".to_owned(), "concurrencySuccess".to_owned()],
            ..claimed.claim
        },
        ..claimed
    };
    let choreographed = |shape: &str| {
        format!("shape: {shape}\ntags: [slice-s-1, m-a]\nwhen:\n  concurrency:\n    rounds: []\n")
    };
    let error = case(&root, "error.yaml", &choreographed("error"));
    let success = case(&root, "success.yaml", &choreographed("concurrencySuccess"));
    let unclaimed = case(
        &root,
        "unclaimed.yaml",
        &choreographed("error").replace("slice-s-1, m-a", "m-a"),
    );

    for path in [&error, &success] {
        let run = adapter.run(path, "pg-full").unwrap();
        assert_eq!(
            (run.exit_code(), diagnostic_code(&run)),
            (1, "run-failed".to_owned())
        );
        assert!(run.to_json().contains("Adapter::replay"));
        let replayed = adapter.replay(path, "pg-full").unwrap();
        assert!(replayed.to_json().contains("no provisioner"));
    }
    let refused = adapter.replay(&unclaimed, "pg-full").unwrap();
    assert_eq!(diagnostic_code(&refused), "unsupported-case-tag");
}
