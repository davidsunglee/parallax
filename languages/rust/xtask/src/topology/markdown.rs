//! The Markdown the binding page declares its topology in: sections, fenced
//! blocks, strict tables and the cells of those tables.

/// The body of the second-level section whose heading starts with `prefix`,
/// up to the next second-level heading.
pub(crate) fn section<'t>(text: &'t str, prefix: &str) -> Option<&'t str> {
    let heading = format!("## {prefix}");
    let start = text
        .match_indices(&heading)
        .find(|(index, _)| *index == 0 || text[..*index].ends_with('\n'))
        .map(|(index, _)| index + heading.len())?;
    let rest = &text[start..];
    Some(rest.find("\n## ").map_or(rest, |end| &rest[..end]))
}

/// The contents of every fenced block whose info string is `info`.
pub(crate) fn fenced_blocks<'t>(text: &'t str, info: &str) -> Vec<&'t str> {
    let opening = format!("```{info}\n");
    text.match_indices(&opening)
        .filter(|(index, _)| *index == 0 || text[..*index].ends_with('\n'))
        .filter_map(|(index, _)| {
            let body = &text[index + opening.len()..];
            body.find("```").map(|end| &body[..end])
        })
        .collect()
}

/// One pipe table: its header cells and each row's cells, trimmed.
#[derive(Debug)]
pub(crate) struct Table {
    pub(crate) header: Vec<String>,
    pub(crate) rows: Vec<Vec<String>>,
}

fn cells(line: &str) -> Vec<String> {
    let inner = line.trim().trim_start_matches('|').trim_end_matches('|');
    inner
        .split('|')
        .map(|cell| cell.trim().to_owned())
        .collect()
}

/// Whether `line` is a delimiter row for a header of `width` cells.
fn is_delimiter(line: &str, width: usize) -> bool {
    let cells = cells(line);
    cells.len() == width
        && cells.iter().all(|cell| {
            let dashes = cell.strip_prefix(':').unwrap_or(cell);
            let dashes = dashes.strip_suffix(':').unwrap_or(dashes);
            !dashes.is_empty() && dashes.chars().all(|character| character == '-')
        })
}

/// Every pipe table in `text`: each run of lines starting with `|` whose
/// second line is a delimiter row as wide as its header.
pub(crate) fn tables(text: &str) -> Vec<Table> {
    let lines: Vec<&str> = text.lines().collect();
    lines
        .chunk_by(|left, right| left.starts_with('|') == right.starts_with('|'))
        .filter(|run| run.first().is_some_and(|line| line.starts_with('|')))
        .filter_map(|run| match run {
            [header, delimiter, rows @ ..] => {
                let header = cells(header);
                is_delimiter(delimiter, header.len()).then(|| Table {
                    header,
                    rows: rows.iter().map(|row| cells(row)).collect(),
                })
            }
            _ => None,
        })
        .collect()
}

/// The names a list cell spells: backticked names separated by `, `, or the
/// explicit empty grant `(none)`. `None` for anything else.
pub(crate) fn names(cell: &str) -> Option<Vec<String>> {
    if cell == "(none)" {
        return Some(Vec::new());
    }
    cell.split(", ")
        .map(|item| {
            item.strip_prefix('`')
                .and_then(|rest| rest.strip_suffix('`'))
                .filter(|name| !name.is_empty() && !name.contains('`'))
                .map(str::to_owned)
        })
        .collect()
}

/// The one name a cell holding a single backticked name spells.
pub(crate) fn name(cell: &str) -> Option<String> {
    names(cell).and_then(|names| match names.as_slice() {
        [name] => Some(name.clone()),
        _ => None,
    })
}

/// The first backticked name in a cell that may carry a label after it, as
/// in `` `parallax-core` (the common runtime) ``.
pub(crate) fn leading_name(cell: &str) -> Option<String> {
    cell.strip_prefix('`')
        .and_then(|rest| rest.split_once('`'))
        .map(|(name, _)| name.to_owned())
        .filter(|name| !name.is_empty())
}

#[cfg(test)]
mod tests {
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
}
