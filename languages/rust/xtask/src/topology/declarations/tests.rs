use super::Declarations;
use crate::topology::scope::Scope;

fn page(children: &str) -> String {
    format!(
        "\
```language-binding
{{\"slice\": \"s\", \"unclaimed\": [\"m-b\"]}}
```

## 7. Source

| Behavioral module | Enforcement scope |
|---|---|
| `m-a` | `core::a` |
| `m-b` | `core` |

| Enforcement scope | Allowed direct first-party dependencies |
|---|---|
| `adapter` | (none) |
| `app` | `core` |
| `core` | (none) |
{child_grants}
| Restricted external package | Granted enforcement scopes |
|---|---|
| `driver` | `adapter` |

| Child enforcement scope | Parent enforcement scope | Import policy |
|---|---|---|
{children}
## 8. Artifacts

| Artifact/package | Production or development-only | External runtime dependencies | Depends on artifacts |
|---|---|---|---|
| `app` (the app) | production | `serde` | `core` |
| `core` | production | (none) | (none) |
",
        child_grants = if children.contains("core::a::b") {
            "| `core::a` | (none) |\n| `core::a::b` | (none) |\n"
        } else if children.contains("core::a") {
            "| `core::a` | (none) |\n"
        } else {
            ""
        }
    )
}

fn scope(name: &str) -> Scope {
    Scope::parse(name).expect("a scope")
}

#[test]
fn reads_every_relation() {
    let declarations =
        Declarations::parse(&page("| `core::a` | `core` | ordinary |\n")).expect("declarations");

    assert_eq!(declarations.modules["m-a"], scope("core::a"));
    assert_eq!(
        declarations.grants[&scope("app")]
            .iter()
            .collect::<Vec<_>>(),
        [&scope("core")]
    );
    assert!(declarations.grants[&scope("core")].is_empty());
    assert!(declarations.restricted["driver"].contains(&scope("adapter")));
    assert_eq!(declarations.children[&scope("core::a")], scope("core"));
    assert_eq!(
        declarations.artifacts["app"]
            .artifacts
            .iter()
            .collect::<Vec<_>>(),
        ["core"]
    );
    assert_eq!(
        declarations.artifacts["app"]
            .externals
            .iter()
            .collect::<Vec<_>>(),
        ["serde"]
    );
    assert!(declarations.artifacts["core"].artifacts.is_empty());
    assert_eq!(declarations.slice, "s");
    assert_eq!(declarations.unclaimed.iter().collect::<Vec<_>>(), ["m-b"]);
}

#[test]
fn resolves_a_path_to_its_most_specific_scope() {
    let declarations = Declarations::parse(&page(
        "| `core::a` | `core` | ordinary |\n| `core::a::b` | `core::a` | ordinary |\n",
    ))
    .expect("declarations");
    let path = |segments: &[&str]| segments.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    let core = scope("core");

    assert_eq!(
        declarations.resolve(&core, &path(&["a", "b", "c"])),
        scope("core::a::b")
    );
    assert_eq!(
        declarations.resolve(&core, &path(&["a", "x"])),
        scope("core::a")
    );
    assert_eq!(declarations.resolve(&core, &path(&["ab"])), core);
    assert_eq!(declarations.resolve(&core, &[]), core);
}

#[test]
fn refuses_a_malformed_relation() {
    let cases = [
        ("a module path no child row declares", page("")),
        (
            "an unknown import policy",
            page("| `core::a` | `core` | sealed |\n"),
        ),
        (
            "a child outside its parent",
            page("| `core::a` | `app` | ordinary |\n"),
        ),
        (
            "a crate declared as a child",
            page("| `core` | `core` | ordinary |\n"),
        ),
        (
            "a child declared twice",
            page("| `core::a` | `core` | ordinary |\n| `core::a` | `core` | ordinary |\n"),
        ),
        ("a row of the wrong width", page("| `core::a` | `core` |\n")),
        (
            "a module owned by two scopes",
            page("| `core::a` | `core` | ordinary |\n").replace(
                "| `m-b` | `core` |",
                "| `m-b` | `core` |\n| `m-b` | `app` |",
            ),
        ),
        (
            "a grant cell of prose",
            page("| `core::a` | `core` | ordinary |\n")
                .replace("| `app` | `core` |", "| `app` | core and more |"),
        ),
        (
            "a scope cell naming two scopes",
            page("| `core::a` | `core` | ordinary |\n")
                .replace("| `m-b` | `core` |", "| `m-b` | `core`, `app` |"),
        ),
        (
            "a module cell naming no module",
            page("| `core::a` | `core` | ordinary |\n").replace("`m-b`", "`b`"),
        ),
        (
            "a missing table",
            page("| `core::a` | `core` | ordinary |\n").replace(
                "| Restricted external package | Granted enforcement scopes |",
                "| Restricted package | Granted enforcement scopes |",
            ),
        ),
        (
            "an artifact list of prose",
            page("| `core::a` | `core` | ordinary |\n")
                .replace("| `serde` | `core` |", "| `serde` | core |"),
        ),
        (
            "an external list of prose",
            page("| `core::a` | `core` | ordinary |\n")
                .replace("| `serde` | `core` |", "| serde | `core` |"),
        ),
        (
            "a scope with no second-table row",
            page("| `core::a` | `core` | ordinary |\n").replace("| `adapter` | (none) |\n", ""),
        ),
        (
            "a restricted package granted to a module path",
            page("| `core::a` | `core` | ordinary |\n")
                .replace("| `driver` | `adapter` |", "| `driver` | `core::a` |"),
        ),
        (
            "two manifests",
            format!(
                "```language-binding\n{{}}\n```\n{}",
                page("| `core::a` | `core` | ordinary |\n")
            ),
        ),
        (
            "an unreadable manifest",
            page("| `core::a` | `core` | ordinary |\n")
                .replace("\"unclaimed\": [\"m-b\"]", "\"unclaimed\": \"m-b\""),
        ),
    ];

    for (case, text) in cases {
        assert!(Declarations::parse(&text).is_err(), "{case}");
    }
}
