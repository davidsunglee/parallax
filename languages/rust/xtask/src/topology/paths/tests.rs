use super::crate_paths;

fn paths(text: &str) -> Vec<String> {
    crate_paths(text)
        .expect("Rust tokens")
        .into_iter()
        .map(|path| format!("{}:{}", path.line, path.segments.join("::")))
        .collect()
}

#[test]
fn reads_a_plain_path_in_an_import_or_an_expression() {
    assert_eq!(
        paths("use crate::sql::render;\nlet x = crate::unit_work::Plan::new();"),
        ["1:sql::render", "2:unit_work::Plan::new"]
    );
}

#[test]
fn reads_each_leaf_of_a_use_tree() {
    assert_eq!(
        paths("use crate::{sql::{self, render::Statement}, unit_work, edit::*};"),
        ["1:sql", "1:sql::render::Statement", "1:unit_work", "1:edit"]
    );
}

#[test]
fn reads_a_tree_spread_across_lines_from_its_first_line() {
    assert_eq!(paths("use crate::{\n    sql,\n};"), ["1:sql"]);
}

#[test]
fn an_alias_ends_its_subtree() {
    assert_eq!(
        paths("use crate::{sql as q, edit};\nuse crate::wire as w;"),
        ["1:sql", "1:edit", "2:wire"]
    );
}

#[test]
fn reads_a_glob_of_the_crate_root_as_the_root() {
    assert_eq!(paths("use crate::*;\nuse crate::{*};"), ["1:", "2:"]);
}

#[test]
fn a_double_slash_inside_a_string_starts_no_comment() {
    assert_eq!(
        paths("connect(\"postgres://host\", crate::config::DEFAULT);\nlet u = \"a\"; // crate::x"),
        ["1:config::DEFAULT"]
    );
}

#[test]
fn literals_and_comments_hold_no_path_whatever_quotes_they_hold() {
    assert_eq!(
        paths(concat!(
            "let quote = '\"'; // See crate::wire::Codec.\n",
            "let url = \"a\\\"//b\"; let x = crate::config::X;\n",
            "let s = r#\"crate::sql \" // \"#; /* crate::edit /* nested */ */\n",
            "fn f<'a>(x: &'a str) -> char { 'c' }",
        )),
        ["2:config::X"]
    );
}

#[test]
fn reads_the_path_rust_reads_through_spacing_comments_and_raw_names() {
    assert_eq!(
        paths("use crate :: sql;\nuse crate::/* why */edit;\nuse crate::r#type::Kind;"),
        ["1:sql", "2:edit", "3:type::Kind"]
    );
}

#[test]
fn leaves_relative_macro_built_and_commented_paths_ungraded() {
    assert_eq!(
        paths(
            "use self::sql;\nuse super::edit;\nlet p = $crate::sql::x;\n// crate::sql\n/// [crate::sql]\nlet q = mycrate::sql;"
        ),
        Vec::<String>::new()
    );
}
