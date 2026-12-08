use std::fs;
use std::path::{Path, PathBuf};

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
    let refusals = [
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

    for refusal in refusals {
        assert_ne!(refusal.unwrap_err().to_string(), "");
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
    }
}

fn case(root: &Path, name: &str, text: &str) -> PathBuf {
    let path = root.join(name);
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
    }
    .run(&claimed, "pg-full")
    .unwrap();
    assert_eq!(diagnostic_code(&unclaimed_command), "unsupported-command");
}

#[test]
fn a_claimed_case_without_a_single_refusing_rule_is_an_error() {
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
fn a_case_outside_the_root_is_echoed_as_given() {
    let root = scratch("outside");
    let elsewhere = scratch("elsewhere");
    let path = case(
        &elsewhere,
        "case.yaml",
        "shape: rejected\ntags: [slice-s-1, m-a]\nwhen:\n  model: {}\n",
    );

    let compiled = adapter(&root, "").compile(&path, "postgres").unwrap();

    assert!(compiled.to_json().contains(&path.display().to_string()));
}
