//! The pure dialect layer: each database's answers to the decisions core's
//! `m-dialect` catalog lists. It performs no I/O and names no driver.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

/// One database's answers, declared by the adapter that executes its SQL.
#[derive(Debug, PartialEq, Eq)]
pub struct Dialect {
    name: &'static str,
    quote: char,
    native_error_code: NativeErrorCode,
}

/// Which native code a database reports a failure under, which is what
/// `m-db-error` classifies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeErrorCode {
    Sqlstate,
}

/// Each dialect's curated keywords, read from core's artifact: a JSON object
/// mapping a dialect identifier to an array of lowercase words.
static RESERVED_WORDS: LazyLock<BTreeMap<&'static str, BTreeSet<&'static str>>> =
    LazyLock::new(|| {
        include_str!("../../../../../core/schemas/dialect-reserved-words.json")
            .split(']')
            .filter_map(|entry| {
                let mut strings = entry.split('"').skip(1).step_by(2);
                strings
                    .next()
                    .map(|dialect| (dialect, strings.collect::<BTreeSet<_>>()))
            })
            .collect()
    });

impl Dialect {
    pub const POSTGRES: Self = Self {
        name: "postgres",
        quote: '"',
        native_error_code: NativeErrorCode::Sqlstate,
    };

    /// The stable identifier a case keys its per-dialect statements by.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        self.name
    }

    #[must_use]
    pub const fn native_error_code(&self) -> NativeErrorCode {
        self.native_error_code
    }

    /// `identifier` as SQL: bare when it is a simple lowercase name outside
    /// the dialect's keywords, and otherwise quoted with every quote character
    /// inside it doubled.
    #[must_use]
    pub fn quote<'i>(&self, identifier: &'i str) -> Cow<'i, str> {
        let simple = identifier.starts_with(|first: char| first.is_ascii_lowercase())
            && identifier
                .chars()
                .all(|rest| rest.is_ascii_lowercase() || rest.is_ascii_digit() || rest == '_');
        let reserved = RESERVED_WORDS
            .get(self.name)
            .is_some_and(|words| words.contains(identifier));
        if simple && !reserved {
            Cow::Borrowed(identifier)
        } else {
            let quote = self.quote;
            let doubled = identifier.replace(quote, &format!("{quote}{quote}"));
            Cow::Owned(format!("{quote}{doubled}{quote}"))
        }
    }
}
