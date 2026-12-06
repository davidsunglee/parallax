//! Enforcement scopes, named as Rust source imports them.

use std::fmt;

/// A crate, such as `parallax_core`, or a module path inside one, such as
/// `parallax_core::sql`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Scope {
    krate: String,
    path: Vec<String>,
}

fn is_identifier(name: &str) -> bool {
    let mut characters = name.chars();
    characters
        .next()
        .is_some_and(|first| first.is_ascii_lowercase() || first == '_')
        && characters.all(|rest| rest.is_ascii_lowercase() || rest.is_ascii_digit() || rest == '_')
}

impl Scope {
    /// The scope `name` spells, or `None` when it is no crate name optionally
    /// followed by `::`-separated module names.
    pub(crate) fn parse(name: &str) -> Option<Self> {
        let mut segments = name.split("::").map(str::to_owned);
        let krate = segments.next().filter(|krate| is_identifier(krate))?;
        let path: Vec<String> = segments.collect();
        path.iter()
            .all(|segment| is_identifier(segment))
            .then_some(Self { krate, path })
    }

    /// The crate-wide scope of the crate named `krate`.
    pub(crate) fn of_crate(krate: &str) -> Self {
        Self {
            krate: krate.to_owned(),
            path: Vec::new(),
        }
    }

    /// The crate-wide scope this scope sits in, which is itself for a crate.
    pub(crate) fn crate_scope(&self) -> Self {
        Self::of_crate(&self.krate)
    }

    /// Whether this is a module path inside a crate rather than a crate.
    pub(crate) fn is_child(&self) -> bool {
        !self.path.is_empty()
    }

    /// The module path inside its crate; empty for a crate.
    pub(crate) fn path(&self) -> &[String] {
        &self.path
    }

    /// Whether `other` is this scope or nested inside it.
    pub(crate) fn contains(&self, other: &Self) -> bool {
        self.krate == other.krate && other.path.starts_with(&self.path)
    }
}

impl fmt::Display for Scope {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.krate)?;
        self.path
            .iter()
            .try_for_each(|segment| write!(formatter, "::{segment}"))
    }
}

#[cfg(test)]
mod tests {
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
}
