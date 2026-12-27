use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::pages::{Fault, Reason as PageReason};
use super::regions::{Reason, Refusal, Region, regions};
use super::{Finding, Stale, listed_roots, stale};
use crate::test_support::{package, target, workspace_of};

const PAGE: &str = "docs/guide/reading.md";
const SOURCE: &str = "tests/api/db/tests/guide.rs";
const OTHER: &str = "tests/api/db/tests/more.rs";

const TEST: &str = "\
#[tokio::test(flavor = \"multi_thread\")]
async fn reads() {
    let id = 1;
    // example: read-one
    let order = find(id)
        .await;

    assert!(order.open);
    // /example
}
";
const CODE: &str = "let order = find(id)\n    .await;\n\nassert!(order.open);";

fn files(files: &[(&str, &str)]) -> BTreeMap<PathBuf, String> {
    files
        .iter()
        .map(|(file, text)| (PathBuf::from(file), (*text).to_owned()))
        .collect()
}

/// What rendering `pages` from `sources`, each the root of a listed test
/// target, changes.
fn rendered(pages: &[(&str, &str)], sources: &[(&str, &str)]) -> Stale {
    let sources = files(sources);
    let listed = sources.keys().cloned().collect();
    stale(&files(pages), &sources, &listed)
}

fn block(id: &str, code: &str) -> String {
    format!("<!-- example: {id} -->\n```rust\n{code}\n```\n<!-- /example -->\n")
}

fn page_fault(line: usize, reason: PageReason) -> Finding {
    Finding::Page {
        page: PathBuf::from(PAGE),
        fault: Fault { line, reason },
    }
}

fn refusal(text: &str) -> Vec<Refusal> {
    regions(text).expect_err(text)
}

/// The one reason `text` is refused for.
fn reason(text: &str) -> Reason {
    let mut refusals = refusal(text);
    assert_eq!(refusals.len(), 1, "{text}\n{refusals:?}");
    refusals.remove(0).reason
}

#[test]
fn a_block_takes_the_code_of_its_test_and_the_prose_stays() {
    let before = "# Reading\n\n```sql\nselect 1;\n```\n\nÉtape one:\n\n";
    let after = "\nThen  read on.  \n\n> ~~~text\n> kept\n> ~~~\n\nno last newline";
    let empty = format!("{before}<!-- example: read-one -->\n<!-- /example -->\n{after}");
    let filled = format!("{before}{}{after}", block("read-one", CODE));
    let source = format!("// É, and a page may show no such example.\n{TEST}");

    assert_eq!(
        rendered(&[(PAGE, &empty)], &[(SOURCE, &source)]),
        Ok(files(&[(PAGE, &filled)]))
    );
    assert_eq!(
        rendered(&[(PAGE, &filled)], &[(SOURCE, &source)]),
        Ok(BTreeMap::new())
    );
}

#[test]
fn a_page_and_a_test_that_differ_are_found_from_either_side() {
    let page = block("read-one", CODE);
    let edited_page = page.replace("open", "closed");
    let edited_test = TEST.replace("open", "closed");

    assert_eq!(
        rendered(&[(PAGE, &edited_page)], &[(SOURCE, TEST)]),
        Ok(files(&[(PAGE, &page)]))
    );
    assert_eq!(
        rendered(&[(PAGE, &page)], &[(SOURCE, &edited_test)]),
        Ok(files(&[(PAGE, &edited_page)]))
    );
}

#[test]
fn a_page_keeps_its_own_line_endings() {
    let page = block("read-one", CODE).replace('\n', "\r\n");

    assert_eq!(
        rendered(&[(PAGE, &page)], &[(SOURCE, TEST)]),
        Ok(BTreeMap::new())
    );
}

#[test]
fn only_a_page_whose_examples_changed_is_rewritten() {
    let current = block("read-one", CODE);
    let old = block("read-one", "old();");

    assert_eq!(
        rendered(
            &[(PAGE, &current), ("docs/guide/writing.md", &old)],
            &[(SOURCE, TEST)]
        ),
        Ok(files(&[("docs/guide/writing.md", &current)]))
    );
}

#[test]
fn an_example_no_page_shows_is_no_finding() {
    let unused = TEST.replace("read-one", "read-two");

    assert_eq!(
        rendered(
            &[(PAGE, &block("read-one", CODE))],
            &[(SOURCE, TEST), (OTHER, &unused)]
        ),
        Ok(BTreeMap::new())
    );
}

#[test]
fn a_guide_that_shows_no_example_is_refused() {
    for pages in [&[][..], &[(PAGE, "# Reading\n")][..]] {
        assert_eq!(
            rendered(pages, &[(SOURCE, TEST)]),
            Err(vec![Finding::ShowsNothing])
        );
    }
}

#[test]
fn an_id_marked_twice_is_refused_in_one_file_or_two() {
    let twice = format!("{TEST}{TEST}");
    for (sources, second) in [
        (vec![(SOURCE, twice.as_str())], (SOURCE, 14)),
        (vec![(SOURCE, TEST), (OTHER, TEST)], (OTHER, 4)),
    ] {
        assert_eq!(
            rendered(&[(PAGE, &block("read-one", CODE))], &sources),
            Err(vec![Finding::Duplicate {
                id: "read-one".to_owned(),
                first: (PathBuf::from(SOURCE), 4),
                second: (PathBuf::from(second.0), second.1),
            }])
        );
    }
}

#[test]
fn a_page_is_refused_where_its_markers_or_fences_are_wrong() {
    let unknown = PageReason::Unknown {
        id: "read-two".to_owned(),
    };
    for (page, line, reason) in [
        (block("read-two", CODE), 1, unknown),
        (block("Read-One", CODE), 1, PageReason::Malformed),
        (
            "\n<!--example: read-one-->\n".to_owned(),
            2,
            PageReason::Malformed,
        ),
        (
            "See <!-- example: read-one -->\n".to_owned(),
            1,
            PageReason::Malformed,
        ),
        ("<!-- example -->\n".to_owned(), 1, PageReason::Malformed),
        ("\n<!-- /example -->\n".to_owned(), 2, PageReason::Unopened),
        (
            "\n<!-- example: read-one -->\n".to_owned(),
            2,
            PageReason::Unclosed,
        ),
        (
            format!("<!-- example: read-one -->\n{}", block("read-one", CODE)),
            2,
            PageReason::Nested,
        ),
        (
            format!(
                "```markdown\n<!-- example: read-one -->\n```\n{}",
                block("read-one", CODE)
            ),
            2,
            PageReason::InsideFence,
        ),
        (
            format!("{}\n~~~~text\n~~~\n", block("read-one", CODE)),
            10,
            PageReason::UnclosedFence,
        ),
        (
            format!("{}\n```text\n~~~\n", block("read-one", CODE)),
            10,
            PageReason::UnclosedFence,
        ),
    ] {
        let found = rendered(&[(PAGE, &page)], &[(SOURCE, TEST)]);
        assert!(
            found
                .as_ref()
                .is_err_and(|findings| findings.contains(&page_fault(line, reason))),
            "{page}\n{found:?}"
        );
    }
}

#[test]
fn rust_code_outside_a_block_is_refused_however_it_is_fenced() {
    for fence in [
        "```rust",
        "``` rust",
        "````rust,ignore",
        "~~~Rust",
        "```rs",
        "- ```rust",
        "12. ```rust",
        "> ```rust",
        "    ```{.rust}",
    ] {
        let page = format!("{}\n{fence}\nlet a = 1;\n", block("read-one", CODE));
        let found = rendered(&[(PAGE, &page)], &[(SOURCE, TEST)]).expect_err(fence);
        assert_eq!(
            found[0],
            page_fault(10, PageReason::UnmarkedRust),
            "{fence}"
        );
    }
}

#[test]
fn an_example_that_would_end_its_own_block_is_refused() {
    for line in ["```", "<!-- /example -->"] {
        let source = TEST.replace(
            "    assert!",
            &format!("    let text = \"\n{line}\n\";\n    assert!"),
        );
        assert_eq!(
            rendered(&[(PAGE, &block("read-one", CODE))], &[(SOURCE, &source)]),
            Err(vec![page_fault(
                1,
                PageReason::EndsBlock {
                    id: "read-one".to_owned()
                }
            )])
        );
    }
}

#[test]
fn a_line_inside_a_literal_keeps_its_indentation() {
    let source = "\
#[test]
fn spans() {
        // example: spans
        let text = \"one
    two\";
        // /example
}
";

    assert_eq!(
        regions(source),
        Ok(vec![Region {
            id: "spans".to_owned(),
            line: 3,
            code: "let text = \"one\n    two\";".to_owned(),
        }])
    );
}

#[test]
fn a_marker_in_a_literal_or_a_block_comment_is_none() {
    let source = "\
#[test]
fn shows() {
    let text = r#\"
    // example: quoted
    // /example
    \"#;
    /* /* */
    // example: commented
    skipped();
    // /example
    */
    /** // example: documented */
    let after = '\"';
    // An example of nothing, and // examples: neither.
}
";

    assert_eq!(regions(source), Ok(Vec::new()));
}

#[test]
fn a_misspelled_or_unpaired_marker_is_refused_at_its_line() {
    for (markers, line, reason) in [
        ("// example: Read\nf();", 3, Reason::Malformed),
        ("//example: read\nf();", 3, Reason::Malformed),
        ("// Example: read\nf();", 3, Reason::Malformed),
        ("// example : read\nf();", 3, Reason::Malformed),
        ("// example:\nf();", 3, Reason::Malformed),
        ("// example: -read\nf();", 3, Reason::Malformed),
        ("/// example: read\nfn f() {}", 3, Reason::Malformed),
        ("f(); // example: read", 3, Reason::Malformed),
        ("f();\n//  /example", 4, Reason::Malformed),
        ("f();\n// /example", 4, Reason::Unopened),
        ("f();\n// example: read\ng();", 4, Reason::Unclosed),
        (
            "// example: read\nf();\n// example: more\ng();\n// /example",
            5,
            Reason::Nested,
        ),
    ] {
        let source = format!("#[test]\nfn reads() {{\n{markers}\n}}\n");
        assert_eq!(refusal(&source), [Refusal { line, reason }], "{markers}");
    }
}

const MARKED: &str = "// example: read\nf();\n// /example\n";

#[test]
fn an_example_outside_a_test_function_is_refused() {
    for source in [
        MARKED.replace("f();", "fn f() {}"),
        format!("fn helper() {{\n{MARKED}}}\n"),
        format!("mod nested {{\n#[test]\nfn reads() {{\n{MARKED}}}\n}}\n"),
        format!("cases! {{\n#[test]\nfn reads() {{\n{MARKED}}}\n}}\n"),
        format!("#[bench]\nfn reads() {{\n{MARKED}}}\n"),
        "#[test]\nfn one() {\n// example: read\nf();\n}\n#[test]\nfn two() {\ng();\n// /example\n}\n"
            .to_owned(),
    ] {
        assert_eq!(reason(&source), Reason::OutsideTest, "{source}");
    }
}

#[test]
fn an_example_in_a_block_of_the_test_is_refused() {
    for body in [
        format!("if ready() {{\n{MARKED}}}"),
        format!("fn helper() {{\n{MARKED}}}"),
        format!("let later = || {{\n{MARKED}}};"),
        format!("discard!(\n{MARKED});"),
        "// example: read\nif ready() {\n// /example\nf();\n}".to_owned(),
    ] {
        let source = format!("#[test]\nfn reads() {{\n{body}\n}}\n");
        assert_eq!(reason(&source), Reason::InsideBlock, "{source}");
    }
}

#[test]
fn an_example_that_is_no_whole_statement_is_refused() {
    for body in [
        "let value =\n// example: read\nf();\n// /example",
        "// example: read\nlet value = f()\n// /example\n.await;",
        "#[rustfmt::skip]\n// example: read\nf();\n// /example",
        "if a {\n}\n// example: read\nelse {\nf();\n}\n// /example",
        "// example: read\nif a {\n}\n// /example\nelse {\nf();\n}",
    ] {
        let source = format!("#[test]\nfn reads() {{\n{body}\n}}\n");
        assert_eq!(reason(&source), Reason::SplitsStatement, "{source}");
    }
    let last = "#[test]\nfn reads() -> T {\n// example: read\nf()\n// /example\n}\n";
    assert!(regions(last).is_ok());
}

#[test]
fn an_example_without_code_is_refused() {
    let source = "#[test]\nfn reads() {\n// example: read\n// nothing\n// /example\n}\n";

    assert_eq!(reason(source), Reason::Empty);
}

#[test]
fn an_example_a_run_may_pass_over_is_refused() {
    let test = format!("fn reads() {{\n{MARKED}}}\n");
    let marked =
        |code: &str| format!("#[test]\nfn reads() {{\n// example: read\n{code}\n// /example\n}}\n");
    for (source, by) in [
        (format!("#[test]\n#[ignore]\n{test}"), "ignore"),
        (
            format!("#[ignore = \"slow\"]\n#[test]\n{test}"),
            "ignore = \"slow\"",
        ),
        (format!("#[cfg(unix)]\n#[test]\n{test}"), "cfg (unix)"),
        (
            format!("#[cfg_attr(unix, ignore)]\n#[test]\n{test}"),
            "cfg_attr (unix , ignore)",
        ),
        (format!("#[test]\n#[should_panic]\n{test}"), "should_panic"),
        (format!("#![cfg(unix)]\n#[test]\n{test}"), "cfg (unix)"),
        (marked("#[cfg(unix)]\nf();"), "cfg (unix)"),
        (marked("g(|| { #[cfg(unix)] f(); });"), "cfg (unix)"),
        (
            format!("#![allow(dead_code)]\n#[test]\n{test}"),
            "allow (dead_code)",
        ),
        (
            format!("#[test]\n#[expect(clippy::all, unused)]\n{test}"),
            "expect (clippy :: all , unused)",
        ),
        (
            marked("#[allow(dead_code)]\nfn uncalled() {}"),
            "allow (dead_code)",
        ),
    ] {
        assert_eq!(
            reason(&source),
            Reason::MayBeSkipped(format!("the attribute `{by}`")),
            "{source}"
        );
    }
    let returns = format!("#[test]\nfn reads() {{\nif !ready() {{ return; }}\n{MARKED}}}\n");
    assert_eq!(
        reason(&returns),
        Reason::MayBeSkipped("a `return` before it".to_owned())
    );
}

#[test]
fn attributes_that_leave_a_test_running_are_admitted() {
    let source = format!(
        "//! Teaches.\n#![allow(clippy::pedantic)]\nuse a::{{b, c}};\n/// Reads.\n#[test]\n#[expect(deprecated)]\nfn reads() {{\n{MARKED}}}\n"
    );

    assert_eq!(regions(&source).map(|regions| regions.len()), Ok(1));
}

#[test]
fn a_source_that_is_no_rust_is_refused() {
    assert!(matches!(
        refusal("fn broken( {").as_slice(),
        [Refusal {
            reason: Reason::Unlexable(_),
            ..
        }]
    ));
}

/// A test package of `surface` with `targets`.
fn test_package(name: &str, directory: &str, targets: &[Value]) -> Value {
    let mut package = package(name, directory, &[]);
    package["targets"] = json!(targets);
    package
}

#[test]
fn only_the_root_of_a_target_whose_tests_are_listed_may_mark_examples() {
    let root =
        |directory: &str, name: &str| target(name, "test", &format!("{directory}/tests/{name}.rs"));
    let mut disabled = root("tests/api/db", "disabled");
    disabled["test"] = json!(false);
    let mut featured = root("tests/api/db", "featured");
    featured["required-features"] = json!(["log"]);
    let workspace = workspace_of(&[
        test_package(
            "parallax-test-api-db",
            "tests/api/db",
            &[
                root("tests/api/db", "guide"),
                root("tests/api/db", "cases"),
                disabled,
                featured,
                target("support", "lib", "tests/api/db/src/lib.rs"),
            ],
        ),
        test_package(
            "parallax-test-api-dbfree",
            "tests/api/dbfree",
            &[root("tests/api/dbfree", "guide")],
        ),
        test_package(
            "parallax-test-unit-dbfree",
            "tests/unit/dbfree",
            &[root("tests/unit/dbfree", "guide")],
        ),
    ]);
    let listed = listed_roots(&workspace, |directory| {
        Ok(if directory == Path::new("tests/api/db") {
            "[[test]]\nname = \"cases\"\nharness = false\n\n[[test]]\nname = \"guide\"\nharness = true\n"
        } else {
            "[package]\n"
        }
        .to_owned())
    })
    .expect("the manifests are read");

    assert_eq!(
        listed,
        BTreeSet::from([SOURCE, "tests/api/dbfree/tests/guide.rs"].map(PathBuf::from))
    );

    let pages = files(&[(PAGE, &block("read-one", CODE))]);
    for file in [
        "tests/api/db/tests/cases.rs",
        "tests/api/db/tests/disabled.rs",
        "tests/api/db/tests/featured.rs",
        "tests/api/db/tests/common/mod.rs",
        "tests/api/later/tests/guide.rs",
    ] {
        assert_eq!(
            stale(&pages, &files(&[(file, TEST)]), &listed),
            Err(vec![Finding::Unscheduled {
                file: PathBuf::from(file),
                line: 4,
            }]),
            "{file}"
        );
    }
}

#[test]
fn a_manifest_that_cannot_be_read_is_no_manifest_without_harness_settings() {
    let workspace = workspace_of(&[test_package("parallax-test-api-db", "tests/api/db", &[])]);

    assert!(listed_roots(&workspace, |_| Err("gone".into())).is_err());
    assert!(listed_roots(&workspace, |_| Ok("[[test".to_owned())).is_err());
}
