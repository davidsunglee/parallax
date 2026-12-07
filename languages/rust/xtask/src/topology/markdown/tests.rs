use super::{fenced_blocks, leading_name, name, names, section, tables};

const PAGE: &str = "\
# Title

## 7. Source

| A | B |
|---|---|
| `a` | `b`, `c` |
| `d` | (none) |

Prose.

| Empty | Table |
|---|---|

## 8. Artifacts

```fence
body
```
";

#[test]
fn a_section_runs_to_the_next_second_level_heading() {
    let source = section(PAGE, "7.").expect("the section");

    assert!(source.contains("| `d` | (none) |"));
    assert!(!source.contains("Artifacts"));
    assert!(section(PAGE, "9.").is_none());
}

#[test]
fn reads_each_table_with_its_rows() {
    let found = tables(section(PAGE, "7.").expect("the section"));

    assert_eq!(found.len(), 2);
    assert_eq!(found[0].header, ["A", "B"]);
    assert_eq!(found[0].rows, [["`a`", "`b`, `c`"], ["`d`", "(none)"]]);
    assert_eq!(found[1].rows, Vec::<Vec<String>>::new());
}

#[test]
fn a_run_without_a_delimiter_row_as_wide_as_its_header_is_no_table() {
    for delimiter in ["| broken | broken |", "|---|", "|---|---|---|", "| | |"] {
        let text = format!("| A | B |\n{delimiter}\n| `a` | `b` |\n");

        assert_eq!(tables(&text).len(), 0, "{delimiter}");
    }
    assert_eq!(tables("| A | B |\n|:--|--:|\n").len(), 1);
}

#[test]
fn reads_a_fenced_block() {
    assert_eq!(fenced_blocks(PAGE, "fence"), ["body\n"]);
    assert_eq!(fenced_blocks(PAGE, "other"), Vec::<&str>::new());
}

#[test]
fn a_list_cell_is_backticked_names_or_the_empty_grant() {
    assert_eq!(
        names("`a`, `b`"),
        Some(vec!["a".to_owned(), "b".to_owned()])
    );
    assert_eq!(names("(none)"), Some(vec![]));
    for prose in ["a", "`a` and `b`", "`a`,`b`", "", "(none), `a`", "``"] {
        assert_eq!(names(prose), None, "{prose}");
    }
}

#[test]
fn a_single_name_cell_holds_exactly_one() {
    assert_eq!(name("`a`"), Some("a".to_owned()));
    assert_eq!(name("`a`, `b`"), None);
    assert_eq!(name("(none)"), None);
}

#[test]
fn a_labelled_cell_leads_with_its_name() {
    assert_eq!(
        leading_name("`parallax-core` (the common runtime)"),
        Some("parallax-core".to_owned())
    );
    assert_eq!(leading_name("parallax-core"), None);
}
