use super::Catalog;

#[test]
fn reads_each_profile_and_its_filter() {
    let catalog =
        Catalog::parse("[profile.dbfree]\ndefault-filter = 'all()'\n[profile.db]\nretries = 1\n")
            .expect("a catalog");

    assert_eq!(catalog.filters["dbfree"].as_deref(), Some("all()"));
    assert_eq!(catalog.filters["db"], None);
    assert_eq!(catalog.filters.len(), 2);
}

#[test]
fn refuses_what_is_no_profile_table() {
    for text in [
        "not toml [",
        "profile = 1\n",
        "[profile]\ndbfree = 1\n",
        "[profile.dbfree]\ndefault-filter = 1\n",
        "[profile.dbfree]\ndefault-filter = 'all()'\n[[profile.dbfree.overrides]]\nplatform = 'cfg(unix)'\ndefault-filter = 'none()'\n",
    ] {
        assert!(Catalog::parse(text).is_err(), "{text}");
    }
}
