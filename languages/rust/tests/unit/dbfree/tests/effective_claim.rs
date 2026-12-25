use parallax_case_runner::claim::{Claim, ClaimError};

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
