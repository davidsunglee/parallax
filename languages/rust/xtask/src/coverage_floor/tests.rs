use super::{Lines, Unreadable};

const DBFREE: &str = "\
SF:/w/crates/a/src/lib.rs
DA:1,3
DA:2,0
DA:3,0
LF:3
LH:1
end_of_record
SF:/w/crates/b/src/lib.rs
DA:1,1
end_of_record
";

const DB: &str = "\
SF:/w/crates/a/src/lib.rs
DA:2,5
DA:4,0
end_of_record
";

#[test]
fn a_line_either_class_ran_is_covered() {
    let lines = Lines::merge([DBFREE, DB]).expect("readable reports");

    assert_eq!(
        (
            lines.percent(),
            lines.uncovered_files().into_iter().collect::<Vec<_>>()
        ),
        (60.0, vec!["/w/crates/a/src/lib.rs"])
    );
}

#[test]
fn one_report_grades_alone() {
    let lines = Lines::merge([DBFREE]).expect("a readable report");

    assert_eq!(lines.percent(), 50.0);
}

#[test]
fn a_report_without_lines_covers_everything() {
    assert_eq!(
        Lines::merge([""]).expect("an empty report").percent(),
        100.0
    );
}

#[test]
fn a_line_record_outside_a_file_or_without_counts_is_refused() {
    assert_eq!(
        Lines::merge(["DA:1,1\n"]),
        Err(Unreadable("DA:1,1".to_owned()))
    );
    assert_eq!(
        Lines::merge(["SF:/w/x.rs\nDA:one,1\n"]),
        Err(Unreadable("DA:one,1".to_owned()))
    );
}
