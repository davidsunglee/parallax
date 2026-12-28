use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::links::Target;
use super::pages::{Fault, Reason as PageReason};
use super::regions::{Reason, Refusal, Region, Unpaired, regions};
use super::{Finding, Stale, listed_roots, read, stale, target_at, unsound};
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
    stale(&read(&files(pages)), &sources, &listed)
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

/// The one reason `text` is refused for, at the line of its first marker.
fn reason(text: &str) -> Reason {
    let marker = text.lines().position(|line| line.contains("// example: "));
    let mut refusals = refusal(text);
    assert_eq!(
        refusals
            .iter()
            .map(|refusal| refusal.line)
            .collect::<Vec<_>>(),
        [marker.expect(text) + 1],
        "{text}\n{refusals:?}"
    );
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
fn no_page_is_rewritten_while_another_is_refused() {
    let old = block("read-one", "old();");
    let noted = old.replace("<!-- /", "A note.\n<!-- /");

    assert_eq!(
        rendered(
            &[
                ("docs/guide/a.md", &old),
                (PAGE, &noted),
                ("docs/guide/z.md", &old)
            ],
            &[(SOURCE, TEST)]
        ),
        Err(vec![page_fault(1, PageReason::Foreign)])
    );
}

#[test]
fn only_a_rendered_block_or_nothing_between_markers_is_replaced() {
    let around =
        |between: &str| format!("<!-- example: read-one -->\n{between}<!-- /example -->\n");
    for between in [
        "",
        "\n",
        "```rust\n```\n",
        "\n```rust\nold();\n\nolder();\n```\n\n",
        "```rust\r\nold();\r\n```\r\n",
    ] {
        assert_eq!(
            rendered(&[(PAGE, &around(between))], &[(SOURCE, TEST)]),
            Ok(files(&[(PAGE, &block("read-one", CODE))])),
            "{between}"
        );
    }
    for between in [
        "A note.\n",
        "A note.\n\n```rust\nold();\n```\n",
        "```rust\nold();\n```\n\nA note.\n",
        "```rust\nold();\n```\nA note.\n```rust\nolder();\n```\n",
        "```text\nold();\n```\n",
        "~~~rust\nold();\n~~~\n",
        "    old();\n",
    ] {
        assert_eq!(
            rendered(&[(PAGE, &around(between))], &[(SOURCE, TEST)]),
            Err(vec![page_fault(1, PageReason::Foreign)]),
            "{between}"
        );
    }
}

#[test]
fn a_page_that_lost_any_one_line_is_refused_or_loses_no_other() {
    let page = format!(
        "# Reading\n\nOne:\n\n{}\n## Then\n\nTwo:\n\n{}\nLast.\n",
        block("read-one", CODE),
        block("read-two", CODE)
    );
    let second = TEST.replace("read-one", "read-two");
    let lines: Vec<&str> = page.split_inclusive('\n').collect();
    let is_frame = |line: &str| line.starts_with("<!--") || line.starts_with("```");
    for lost in 0..lines.len() {
        let edited = [&lines[..lost], &lines[lost + 1..]].concat().concat();
        match rendered(&[(PAGE, &edited)], &[(SOURCE, TEST), (OTHER, &second)]) {
            Err(findings) => assert!(is_frame(lines[lost]), "{edited}\n{findings:?}"),
            Ok(stale) => {
                assert!(!is_frame(lines[lost]), "{edited}");
                let kept = stale.get(Path::new(PAGE)).unwrap_or(&edited);
                assert!([&edited, &page].contains(&kept), "{edited}\n{kept}");
            }
        }
    }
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
fn a_source_with_a_refused_marker_is_no_source_without_examples() {
    let mistyped = TEST.replace("// /example", "// / example");

    assert_eq!(
        rendered(
            &[(PAGE, &block("read-one", CODE))],
            &[(SOURCE, TEST), (OTHER, &mistyped)]
        ),
        Err(refusal(&mistyped)
            .into_iter()
            .map(|refusal| Finding::Source {
                file: PathBuf::from(OTHER),
                refusal,
            })
            .collect())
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

/// Every fault of a page that shows the example and then goes on with `rest`,
/// each at its line of `rest`.
fn faults_after(rest: &str) -> Vec<(usize, PageReason)> {
    let page = format!("{}\n{rest}", block("read-one", CODE));
    rendered(&[(PAGE, &page)], &[(SOURCE, TEST)])
        .err()
        .into_iter()
        .flatten()
        .map(|finding| match finding {
            Finding::Page { fault, .. } => (fault.line - 9, fault.reason),
            other => panic!("{page}\n{other}"),
        })
        .collect()
}

#[test]
fn a_page_is_refused_where_its_markers_do_not_pair() {
    let nested = format!("<!-- example: read-one -->\n{}", block("read-one", CODE));
    let unknown = PageReason::Unknown {
        id: "read-two".to_owned(),
    };
    let unpaired = PageReason::Unpaired;
    for (rest, faults) in [
        (block("read-two", CODE), vec![(1, unknown)]),
        (
            "\n<!-- /example -->\n".to_owned(),
            vec![(2, unpaired(Unpaired::Unopened))],
        ),
        (
            "\n<!-- example: read-one -->\n".to_owned(),
            vec![(2, unpaired(Unpaired::Unclosed))],
        ),
        (nested, vec![(2, unpaired(Unpaired::Nested))]),
    ] {
        assert_eq!(faults_after(&rest), faults, "{rest}");
    }
}

#[test]
fn html_that_is_no_marker_is_refused() {
    for html in [
        "<!-- example: Read-One -->",
        "<!-- example: -read -->",
        "<!--example: read-one-->",
        "<!-- example:  -->",
        "<!-- example -->",
        "<!-- /example --> and more",
        "See <!-- example: read-one -->",
        "- <!-- example: read-one -->",
        "  <!-- example: read-one -->",
        "<!-- a note -->",
        "<pre>let order = 1;</pre>",
        "See <pre>let order = 1;</pre>",
        "> <PRE><code>\n> let order = 1;\n> </code></PRE>",
        "<details>\n<!-- example: read-one -->\n<!-- /example -->\n</details>",
    ] {
        assert_eq!(faults_after(html)[0], (1, PageReason::Html), "{html}");
    }
}

#[test]
fn code_outside_an_example_is_refused_unless_it_names_another_language() {
    let rust = "let a = 1;";
    for code in [
        format!("```rust\n{rust}\n```"),
        format!("``` rust\n{rust}\n```"),
        format!("````rust,ignore\n{rust}\n````"),
        format!("~~~Rust\n{rust}\n~~~"),
        format!("```rs\n{rust}\n```"),
        format!("```{{.rust}}\n{rust}\n```"),
        format!("```text rust\n{rust}\n```"),
        format!("```\n{rust}\n```"),
        format!("~~~\n{rust}\n~~~"),
        format!("  ```\n  {rust}\n  ```"),
        format!("- ```\n  {rust}\n  ```"),
        format!("12. ```rust\n    {rust}\n    ```"),
        format!("- > ```rust\n  > {rust}\n  > ```"),
        format!("[^1]: ```rust\n    {rust}\n    ```\n\nA note.[^1]"),
        format!("    {rust}"),
        format!("\t{rust}"),
        format!("-     {rust}"),
        format!(">     {rust}"),
    ] {
        assert_eq!(
            faults_after(&code),
            [(1, PageReason::UnmarkedCode)],
            "{code}"
        );
    }
    assert_eq!(
        faults_after(&format!("- item\n\n      {rust}")),
        [(3, PageReason::UnmarkedCode)]
    );
    for prose in [
        format!("`{rust}` and `Edited<R>`, and <https://example.com>."),
        format!("A paragraph\n    {rust}"),
        format!("````text\n```rust\n{rust}\n```\n````"),
        "```text\n<!-- a note -->\n<pre>\n```".to_owned(),
        "- item\n\n  ```toml\n  a = 1\n  ```".to_owned(),
        "```json\n```\n\n~~~sql\n~~~\n\n```bash\n```".to_owned(),
    ] {
        assert_eq!(faults_after(&prose), [], "{prose}");
    }
}

#[test]
fn a_line_in_code_that_reads_as_a_marker_is_refused() {
    let swallowed = format!("~~~text\noutput\n\n{}\n~~~\n", block("read-one", CODE));
    assert_eq!(
        faults_after(&swallowed),
        [
            (4, PageReason::MarkerInCode),
            (11, PageReason::MarkerInCode)
        ]
    );
    for line in [
        "<!--example: Read",
        "  <!-- / example -->",
        "a <!-- /example -->",
    ] {
        assert_eq!(
            faults_after(&format!("> ```text\n> output\n> {line}\n> ```\n")),
            [(3, PageReason::MarkerInCode)],
            "{line}"
        );
    }
}

#[test]
fn a_fence_ends_with_the_quotation_or_the_item_that_holds_it() {
    for open in ["> ~~~text\n> output", "- ~~~text\n  output"] {
        assert_eq!(
            faults_after(&format!("{open}\n\n~~~rust\nread();\n~~~\n")),
            [
                (1, PageReason::UnclosedFence),
                (4, PageReason::UnmarkedCode)
            ],
            "{open}"
        );
    }
    for open in [
        "```text",
        "~~~~text\n~~~",
        "```text\n~~~",
        "```text\n``` x",
        "~~~sql\nselect 1;~~~",
        "~~~sql\nselect 1;\n    ~~~",
        "> ~~~sql\n> select 1; ~~~\n> ",
    ] {
        for page in [open.to_owned(), format!("{open}\n")] {
            assert_eq!(
                faults_after(&page),
                [(1, PageReason::UnclosedFence)],
                "{page}"
            );
        }
    }
}

#[test]
fn an_example_whose_block_could_not_be_replaced_is_refused() {
    let holding =
        |lines: &str| TEST.replace("assert!", &format!("a(\"\n{lines}\n\");\n    assert!"));
    let empty = "<!-- example: read-one -->\n<!-- /example -->\n";
    for line in ["```", "<!-- /example -->", "<!-- example: read-two -->"] {
        assert_eq!(
            rendered(&[(PAGE, empty)], &[(SOURCE, &holding(line))]),
            Err(vec![page_fault(
                1,
                PageReason::Unshowable {
                    id: "read-one".to_owned()
                }
            )]),
            "{line}"
        );
    }
    assert!(rendered(&[(PAGE, empty)], &[(SOURCE, &holding("<!-- a note -->"))]).is_ok());
}

#[test]
fn a_string_keeps_its_value_or_the_example_is_refused() {
    let source = |line: &str| {
        format!(
            "#[test]\nfn spans() {{\n    // example: spans\n    let text = \"one\n{line}\";\n    // /example\n}}\n"
        )
    };

    assert_eq!(
        regions(&source("  two")),
        Ok(vec![Region {
            id: "spans".to_owned(),
            line: 3,
            code: "let text = \"one\n  two\";".to_owned(),
        }])
    );
    assert_eq!(reason(&source("      two")), Reason::NotStatements);
}

#[test]
fn a_file_without_markers_is_not_read_as_rust() {
    for source in [
        "fn broken( {",
        "// An example of nothing, and // examples: neither.\n",
        "const HOST: &str = \"https://example.com\";\n",
    ] {
        assert_eq!(regions(source), Ok(Vec::new()), "{source}");
    }
}

#[test]
fn a_misspelled_or_unpaired_marker_is_refused_at_its_line() {
    for (markers, line, reason) in [
        ("// example: Read\nf();", 3, Reason::Malformed),
        ("//example: read\nf();", 3, Reason::Malformed),
        ("// Example: read\nf();", 3, Reason::Malformed),
        ("// example : read\nf();", 3, Reason::Malformed),
        ("// example read\nf();", 3, Reason::Malformed),
        ("// example:\nf();", 3, Reason::Malformed),
        ("// example: \nf();", 3, Reason::Malformed),
        ("// example: -read\nf();", 3, Reason::Malformed),
        ("/// example: read\nfn f() {}", 3, Reason::Malformed),
        ("f(); // example: read", 3, Reason::Malformed),
        ("f();\n//  /example", 4, Reason::Malformed),
        ("f();\n// / example", 4, Reason::Malformed),
        ("f();\n// /example.", 4, Reason::Malformed),
        ("f(); // /example", 3, Reason::Malformed),
        ("f();\n// /example", 4, Reason::Unpaired(Unpaired::Unopened)),
        (
            "f();\n// example: read\ng();",
            4,
            Reason::Unpaired(Unpaired::Unclosed),
        ),
        (
            "// example: read\nf();\n// example: more\ng();\n// /example",
            5,
            Reason::Unpaired(Unpaired::Nested),
        ),
    ] {
        let source = format!("#[test]\nfn reads() {{\n{markers}\n}}\n");
        assert_eq!(refusal(&source), [Refusal { line, reason }], "{markers}");
    }
}

#[test]
fn what_is_wrong_is_listed_by_line() {
    let source = "// example: read\nfn f() {}\n// /example\n// example\n";
    let page = "```\n```\n\n<!-- /example -->\n\n<!-- a note -->\n";

    assert_eq!(
        refusal(source)
            .iter()
            .map(|found| found.line)
            .collect::<Vec<_>>(),
        [1, 4]
    );
    assert_eq!(
        faults_after(page)
            .iter()
            .map(|(line, _)| *line)
            .collect::<Vec<_>>(),
        [1, 4, 6]
    );
}

const MARKED: &str = "// example: read\nf();\n// /example\n";

#[test]
fn an_example_outside_a_test_function_is_refused() {
    for source in [
        MARKED.replace("f();", "fn f() {}"),
        MARKED.replace("f();", "#[test]\nfn reads() {\nf();\n}"),
        format!("fn helper() {{\n{MARKED}}}\n"),
        format!("mod nested {{\n#[test]\nfn reads() {{\n{MARKED}}}\n}}\n"),
        format!("cases! {{\n#[test]\nfn reads() {{\n{MARKED}}}\n}}\n"),
        format!("#[bench]\nfn reads() {{\n{MARKED}}}\n"),
        format!("const TEXT: &str = \"\n{MARKED}\";\n"),
        "#[test]\nfn one() {\n// example: read\nf();\n}\n#[test]\nfn two() {\ng();\n// /example\n}\n"
            .to_owned(),
    ] {
        assert_eq!(reason(&source), Reason::OutsideTest, "{source}");
    }
}

#[test]
fn lines_that_are_no_whole_statements_of_the_test_are_refused() {
    for body in [
        // Inside a block or a group of the test.
        &format!("if ready() {{\n{MARKED}}}"),
        &format!("fn helper() {{\n{MARKED}}}"),
        &format!("let later = || {{\n{MARKED}}};"),
        &format!("discard!(\n{MARKED});"),
        "// example: read\nif ready() {\n// /example\nf();\n}",
        // No code.
        "// example: read\n// /example",
        "// example: read\n// nothing\n// /example",
        // A part of a statement.
        "let value =\n// example: read\nf();\n// /example",
        "let value =\n// example: read\nf();\ng();\n// /example",
        "// example: read\nlet value = f()\n// /example\n.await;",
        "// example: read\nlet value = f()\n// /example\n;",
        "// example: read\nlet same = Customer { id: 1 }\n// /example\n== expected;",
        "// example: read\nlet same = Customer { id: 1 }\n// /example\n;",
        "// example: read\nmatch a {}\n// /example\n.b();",
        "let found = Customer { id: 1 }\n// example: read\n== expected;\nf();\n// /example",
        "let value = a\n// example: read\n-1;\nf();\n// /example",
        "/// Reads.\n// example: read\nfn f() {}\n// /example",
        "if a {\n}\n// example: read\nelse {\nf();\n}\n// /example",
        "// example: read\nif a {\n}\n// /example\nelse {\nf();\n}",
        // Inside a literal or a block comment.
        &format!("let text = r#\"\n{MARKED}\"#;"),
        &format!("/* /* */\n{MARKED}*/"),
        "/*\n// example: read\n*/\nf();\n// /example",
        "// example: read\nf();\n/*\n// /example\n*/",
        "/*\n// example: read\n*/ f(); /*\n// /example\n*/",
    ] {
        let source = format!("#[test]\nfn reads() {{\n{body}\n}}\n");
        assert_eq!(reason(&source), Reason::NotStatements, "{source}");
    }
    for body in [
        "// example: read\nf()\n// /example",
        "if a {}\n// example: read\nmatch a {}\nm! {}\n// /example\n(b)();",
        "// example: read\n/// Reads.\nfn f() {}\n// Then runs.\nf();\n// /example",
    ] {
        let source = format!("#[test]\nfn reads() -> T {{\n{body}\n}}\n");
        assert_eq!(regions(&source).map(|regions| regions.len()), Ok(1));
    }
}

#[test]
fn an_attribute_that_may_hide_an_example_is_refused_wherever_it_stands() {
    let test = format!("fn reads() {{\n{MARKED}}}\n");
    let inside = |code: &str| format!("#[test]\nfn reads() {{\n{code}\n{MARKED}}}\n");
    for attribute in [
        "ignore",
        "ignore = \"slow\"",
        "cfg (unix)",
        "cfg_attr (unix , ignore)",
        "should_panic",
        "allow (dead_code)",
        "allow (warnings)",
        "expect (clippy :: all , unused)",
        "r#ignore",
        "unsafe (no_mangle)",
        "rustfmt :: skip",
    ] {
        for source in [
            format!("#![{attribute}]\n#[test]\n{test}"),
            format!("#[{attribute}]\n#[test]\n{test}"),
            format!("#[test]\n#[{attribute}]\n{test}"),
            inside(&format!("#![{attribute}]\ng();")),
            inside(&format!("#[{attribute}]\nfn uncalled() {{}}")),
            inside(&format!("fn uncalled() {{\n#![{attribute}]\n}}")),
            inside(&format!("g(|| {{ #[{attribute}] f(); }});")),
            inside(&format!("m!(#[{attribute}] f());")),
        ] {
            assert_eq!(
                reason(&source),
                Reason::Attribute(attribute.to_owned()),
                "{source}"
            );
        }
    }
    let nested = inside("#[test]\nfn uncalled() {}");
    assert_eq!(reason(&nested), Reason::Attribute("test".to_owned()));
}

#[test]
fn attributes_that_leave_a_test_running_are_admitted() {
    let source = format!(
        "//! Teaches.\nuse a::{{b, c}};\n#[cfg(unix)]\nmod apart;\n/// Reads.\n#[tokio::test(flavor = \"multi_thread\")]\nasync fn reads() {{\n#[derive(Entity)]\n#[parallax(table = \"a\")]\nstruct A;\n#[tokio::main]\nasync fn main() {{}}\nlet a = vec![1];\n{MARKED}}}\n#[ignore]\n#[test]\nfn other() {{}}\n"
    );

    assert_eq!(regions(&source).map(|regions| regions.len()), Ok(1));
}

#[test]
fn an_example_after_a_return_is_refused() {
    for before in ["if !ready() { return; }", "m!(return);"] {
        let source = format!("#[test]\nfn reads() {{\n{before}\n{MARKED}}}\n");
        assert_eq!(reason(&source), Reason::Return, "{source}");
    }
    let elsewhere =
        format!("fn ready() {{\nreturn;\n}}\n#[test]\nfn reads() {{\n{MARKED}return;\n}}\n");
    assert_eq!(regions(&elsewhere).map(|regions| regions.len()), Ok(1));
}

#[test]
fn a_marked_source_that_is_no_rust_is_refused_at_its_line() {
    let test = format!("#[test]\nfn reads() {{\n{MARKED}}}\n");
    for (source, at) in [
        (format!("{test}\nfn broken() }}\n"), 8),
        (format!("{test}\nfn broken( {{\n\n"), 8),
        (format!("{test}\nfn broken() -> {{}}\n"), 8),
        (format!("\n\nfn broken() -> {{}}\n{test}"), 3),
    ] {
        let refusals = refusal(&source);
        let [
            Refusal {
                line,
                reason: Reason::Unparsable(_),
            },
        ] = refusals.as_slice()
        else {
            panic!("{source}\n{refusals:?}")
        };
        assert_eq!(*line, at, "{source}");
    }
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
            stale(&read(&pages), &files(&[(file, TEST)]), &listed),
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

const MANIFEST: &str = "\
```toml
[dependencies]
parallax = { git = \"https://example.com/p\", tag = \"v1\", features = [\"serde\"] }
parallax-postgres = { git = \"https://example.com/p\", tag = \"v1\" }
tokio = \"1\"
```
";

/// What is wrong with the links and manifests of `pages`, beside which the
/// repository holds a specification and a script.
fn unsound_in(pages: &[(&str, &str)]) -> Vec<Finding> {
    let pages = files(pages);
    unsound(&read(&pages), "v1", |path| {
        Ok(match path.to_str() {
            Some("core/spec/writes.md") => Target::Markdown(
                "# `Amend` & replace\n\nTwice\n-----\n\n## Twice\n\n```text\n# No heading\n```\n"
                    .to_owned(),
            ),
            Some("" | "languages/rust/docs/guide/shop.sql") => Target::Other,
            _ => Target::Missing,
        })
    })
    .expect("every target is readable")
}

#[test]
fn a_link_leads_to_a_file_or_a_heading_of_the_repository() {
    for link in [
        "../../../../core/spec/writes.md",
        "../../../../core/spec/writes.md#amend--replace",
        "../../../../core/spec/writes.md#twice",
        "../../../../core/spec/writes.md#twice-1",
        "../../../..",
        "shop.sql",
        "./shop.sql",
        "../guide/reading.md#its-own",
        "reading.md#its-own",
        "#its-own",
        "https://example.com/gone?a=%20#nowhere",
        "mailto:someone@example.com",
    ] {
        for page in [
            format!("{MANIFEST}\n## Its own\n\nSee [this]({link}).\n"),
            format!("{MANIFEST}\n## Its own\n\n![this][]\n\n[this]: {link}\n"),
        ] {
            assert_eq!(unsound_in(&[(PAGE, &page)]), [], "{page}");
        }
    }
}

#[test]
fn a_link_that_leads_nowhere_is_found_where_it_stands() {
    let missing_file = |link: &str| PageReason::MissingFile { link: link.into() };
    let missing_heading = |link: &str| PageReason::MissingHeading { link: link.into() };
    let unfollowed = |link: &str| PageReason::Unfollowed { link: link.into() };
    for (link, reason) in [
        ("writing.md", missing_file as fn(&str) -> PageReason),
        ("../../../core/spec/writes.md#twice", missing_file),
        ("../../../../core/spec/writes.md#Twice", missing_heading),
        ("../../../../core/spec/writes.md#twice-2", missing_heading),
        (
            "../../../../core/spec/writes.md#no-heading",
            missing_heading,
        ),
        ("shop.sql#L1", missing_heading),
        ("#elsewhere", missing_heading),
        ("/languages/rust/docs/guide/shop.sql", unfollowed),
        ("//example.com/shop.sql", unfollowed),
        ("../../../../../shop.sql", unfollowed),
        ("shop.sql?plain=1", unfollowed),
        ("shop%2Esql", unfollowed),
        ("#its%2Down", unfollowed),
    ] {
        let page = format!("{MANIFEST}\nSee\n[this]({link}).\n");
        assert_eq!(
            unsound_in(&[(PAGE, &page)]),
            [page_fault(9, reason(link))],
            "{link}"
        );
    }
}

#[test]
fn a_reference_that_nothing_defines_is_found_where_it_stands() {
    for reference in ["[Writing][next]", "![Writing][next]", "[next][]"] {
        let page = format!("{MANIFEST}\nSee\n{reference}.\n");
        let label = "next".to_owned();
        assert_eq!(
            unsound_in(&[(PAGE, &page)]),
            [page_fault(9, PageReason::Undefined { label })],
            "{reference}"
        );
    }
    let prose = format!("{MANIFEST}\nA note [sic], and `rows[0][1]`.\n");
    assert_eq!(unsound_in(&[(PAGE, &prose)]), []);
}

#[test]
fn a_target_that_cannot_be_read_is_not_a_missing_one() {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR"));
    let at = |path: &str| target_at(&directory.join(path));

    assert!(matches!(at("Cargo.toml"), Ok(Target::Other)));
    assert!(matches!(at("src"), Ok(Target::Other)));
    assert!(matches!(at("../TESTING.md"), Ok(Target::Markdown(_))));
    assert!(matches!(at("gone.md"), Ok(Target::Missing)));
    assert!(matches!(at("Cargo.toml/gone"), Ok(Target::Missing)));
    assert!(at(&"long".repeat(1000)).is_err());

    let page = files(&[(PAGE, "[this](writing.md)")]);
    assert!(unsound(&read(&page), "v1", |_| Err("denied".into())).is_err());
}

#[test]
fn the_manifests_of_the_guide_name_one_release() {
    let later =
        "```toml\nparallax-telemetry = { git = \"https://example.com/p\", tag = \"v1\" }\n```\n";
    let pages = [(PAGE, MANIFEST), ("docs/guide/writing.md", later)];
    assert_eq!(unsound_in(&pages), []);
}

#[test]
fn a_crate_of_another_release_is_found_beside_the_guide_s_first() {
    for (from, to, git, tag) in [
        (
            "example.com/p",
            "example.com/fork",
            "https://example.com/fork",
            "v1",
        ),
        ("v1", "v2", "https://example.com/p", "v2"),
    ] {
        let first = MANIFEST.lines().nth(2).expect("a dependency");
        let page = MANIFEST.replacen(first, &first.replace(from, to), 1);
        let found = unsound_in(&[(PAGE, &page)]);
        let [Finding::Page { fault, .. }] = found.as_slice() else {
            panic!("one crate differs, not {found:?}");
        };
        assert_eq!(
            fault.to_string(),
            format!(
                "1: `parallax-postgres` is taken from `https://example.com/p` at `v1`, \
                 and the guide's first Parallax crate from `{git}` at `{tag}`"
            )
        );
    }

    let later = "Then:\n\n```toml\nparallax-telemetry = { git = \"https://example.com/p\", tag = \"v2\" }\n```\n";
    let found = unsound_in(&[(PAGE, MANIFEST), ("docs/guide/writing.md", later)]);
    let [Finding::Page { page, fault }] = found.as_slice() else {
        panic!("one crate differs, not {found:?}");
    };
    assert_eq!(
        (page.as_path(), fault.line),
        (Path::new("docs/guide/writing.md"), 3)
    );
}

#[test]
fn a_guide_that_installs_another_version_than_the_workspace_s_is_refused() {
    let page = MANIFEST.replace("v1", "v2");
    let found = unsound_in(&[(PAGE, &page)]);
    let [finding] = found.as_slice() else {
        panic!("the guide names one release, not {found:?}");
    };
    assert_eq!(
        finding.to_string(),
        "the guide takes the Parallax crates from `https://example.com/p` at `v2`, \
         and the workspace's version is released as `v1`"
    );
}

#[test]
fn a_crate_that_names_no_release_is_refused() {
    for dependency in [
        "\"0.1.0\"",
        "{ git = \"https://example.com/p\" }",
        "{ tag = \"v1\" }",
        "{ git = \"https://example.com/p\", tag = 1 }",
        "{ git = \"https://example.com/p\", tag = \"v1\", branch = \"main\" }",
        "{ path = \"../parallax\" }",
        "{ git = \"https://example.com/p\", tag = \"v1\", package = \"other\" }",
    ] {
        let page = format!("```toml\n[dependencies]\nparallax-postgres = {dependency}\n```\n");
        let package = "parallax-postgres".to_owned();
        assert_eq!(
            unsound_in(&[(PAGE, &page)]),
            [page_fault(1, PageReason::Unpinned { package })],
            "{dependency}"
        );
    }
}

#[test]
fn a_crate_named_elsewhere_than_in_the_form_a_page_shows_is_refused() {
    let release = "git = \"https://example.com/p\"\ntag = \"v1\"";
    let inline = "{ git = \"https://example.com/p\", tag = \"v1\" }";
    for manifest in [
        format!("package = \"parallax\"\n{release}"),
        format!("[dependencies.orm]\npackage = \"parallax\"\n{release}"),
        format!("[dev-dependencies]\nparallax = {inline}"),
        format!("[target.'cfg(unix)'.dependencies]\nparallax = {inline}"),
        format!("[workspace.dependencies]\nparallax = {inline}"),
    ] {
        let page = format!("```toml\n{manifest}\n```\n");
        let package = "parallax".to_owned();
        assert_eq!(
            unsound_in(&[(PAGE, &page)]),
            [page_fault(1, PageReason::Unpinned { package })],
            "{manifest}"
        );
    }
}

#[test]
fn a_feature_may_name_a_crate() {
    let feature = "[features]\nparallax-telemetry = [\"dep:parallax-telemetry\"]\n";
    let page = MANIFEST.replace("[dependencies]", &format!("{feature}\n[dependencies]"));
    assert_eq!(unsound_in(&[(PAGE, &page)]), []);
}

#[test]
fn a_guide_whose_manifests_say_nothing_of_parallax_is_refused() {
    for page in ["", "```toml\n[dependencies]\nparallaxed = \"1\"\n```\n"] {
        assert_eq!(unsound_in(&[(PAGE, page)]), [Finding::InstallsNothing]);
    }
    let found = unsound_in(&[(PAGE, "```toml\n[dependencies\n```\n")]);
    assert!(
        matches!(
            found.as_slice(),
            [Finding::Page {
                fault: Fault {
                    line: 1,
                    reason: PageReason::InvalidToml(_)
                },
                ..
            }]
        ),
        "{found:?}"
    );
}
