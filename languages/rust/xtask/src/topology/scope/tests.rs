use super::Scope;

fn scope(name: &str) -> Scope {
    Scope::parse(name).expect("a scope")
}

#[test]
fn parses_a_crate_and_a_module_path() {
    assert!(!scope("parallax_core").is_child());
    assert_eq!(
        scope("parallax_core::sql::render").path(),
        ["sql", "render"]
    );
    assert_eq!(
        scope("parallax_core::sql").to_string(),
        "parallax_core::sql"
    );
    assert_eq!(
        scope("parallax_core::sql").crate_scope(),
        scope("parallax_core")
    );
}

#[test]
fn refuses_what_no_rust_path_spells() {
    for name in [
        "parallax-core",
        "",
        "Parallax",
        "parallax_core::",
        "a::b c",
        "1st",
    ] {
        assert_eq!(Scope::parse(name), None, "{name}");
    }
}

#[test]
fn a_scope_contains_itself_and_what_is_nested_in_it() {
    let sql = scope("parallax_core::sql");

    assert!(sql.contains(&sql));
    assert!(sql.contains(&scope("parallax_core::sql::render")));
    assert!(scope("parallax_core").contains(&sql));
    assert!(!sql.contains(&scope("parallax_core")));
    assert!(!sql.contains(&scope("parallax_core::sqlite")));
    assert!(!sql.contains(&scope("parallax::sql")));
}
