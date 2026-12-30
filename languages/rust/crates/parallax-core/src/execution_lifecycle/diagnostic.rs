use std::error::Error as StdError;
use std::fmt::{self, Write as _};
use std::panic::{AssertUnwindSafe, catch_unwind};

use super::BoxError;
use crate::db_error::{DatabaseError, DatabaseErrorKind};
use crate::error::Error;

/// The most bytes of a failure's message a diagnostic keeps.
const MESSAGE_LIMIT: usize = 8 * 1024;

/// The most bytes of a failure's cause chain a diagnostic keeps.
const CAUSE_CHAIN_LIMIT: usize = 64 * 1024;

/// The most causes a diagnostic follows, since a chain may lead back to itself.
const CAUSE_LIMIT: usize = 128;

/// What stands for text that could not be extracted.
const UNAVAILABLE: &str = "<unavailable>";

/// What a failure said of itself, detached from it.
///
/// Its message and cause chain may hold what the database server or a
/// driver reported, stored values and login names included.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailureDiagnostic {
    type_name: &'static str,
    code: Option<&'static str>,
    message: Bounded,
    cause_chain: Bounded,
}

/// How a diagnostic names Parallax's own error, by its public path.
const PARALLAX_ERROR: &str = "parallax::Error";

impl FailureDiagnostic {
    pub(super) fn of(failure: &Error) -> Self {
        Self::rendered(PARALLAX_ERROR, Some(failure.code()), failure)
    }

    /// The diagnostic of what a transaction's closure returned: an error of the
    /// type `type_name`, which need not say anything of itself, so only the
    /// Parallax failure it `propagated` does.
    pub(super) fn of_returned(type_name: &'static str, propagated: Option<&Error>) -> Self {
        let described = propagated.map_or_else(
            || Self {
                type_name,
                code: None,
                message: Bounded::unavailable(MESSAGE_LIMIT),
                cause_chain: Bounded::unavailable(CAUSE_CHAIN_LIMIT),
            },
            Self::of,
        );
        if type_name == std::any::type_name::<Error>() {
            described
        } else {
            Self {
                type_name,
                ..described
            }
        }
    }

    /// The diagnostic of what a lifecycle callback returned. Boxed, an error
    /// that is not Parallax's has lost its type's name.
    pub(super) fn of_boxed(failure: &BoxError) -> Self {
        match failure.downcast_ref::<Error>() {
            Some(failure) => Self::of(failure),
            None => Self::rendered("dyn std::error::Error", None, failure.as_ref()),
        }
    }

    fn rendered(
        type_name: &'static str,
        code: Option<&'static str>,
        failure: &(dyn StdError + 'static),
    ) -> Self {
        let mut message = Bounded::of_at_most(MESSAGE_LIMIT);
        message.push_error(failure);
        Self {
            type_name,
            code,
            message,
            cause_chain: cause_chain(failure),
        }
    }

    /// The failure's type: `parallax::Error` for Parallax's own, the path of
    /// the type a transaction's closure returned, and `dyn std::error::Error`
    /// for another a lifecycle callback returned boxed.
    #[must_use]
    pub fn type_name(&self) -> &str {
        self.type_name
    }

    /// The stable code of a failure that has one.
    #[must_use]
    pub fn code(&self) -> Option<&str> {
        self.code
    }

    /// The failure as it displays, in at most 8 KiB, or `<unavailable>` where
    /// displaying it failed. An error a transaction's closure returned reads as
    /// the Parallax failure it propagates, and `<unavailable>` where it
    /// propagates none.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message.text
    }

    #[must_use]
    pub fn message_truncated(&self) -> bool {
        self.message.truncated
    }

    /// The failure and each error its `source()` leads to, outermost first and
    /// each after the first on a line starting `caused by: `, in at most 64
    /// KiB.
    #[must_use]
    pub fn cause_chain(&self) -> &str {
        &self.cause_chain.text
    }

    #[must_use]
    pub fn cause_chain_truncated(&self) -> bool {
        self.cause_chain.truncated
    }
}

/// What a failed Database Call said of itself, and what the database reported
/// where the failure was its own.
#[derive(Debug, Clone, Copy)]
pub struct DatabaseFailureDiagnostic<'a> {
    failure: &'a FailureDiagnostic,
    database: Option<&'a DatabaseError>,
}

impl<'a> DatabaseFailureDiagnostic<'a> {
    pub(super) fn new(failure: &'a FailureDiagnostic, database: Option<&'a DatabaseError>) -> Self {
        Self { failure, database }
    }

    #[must_use]
    pub fn failure(&self) -> &'a FailureDiagnostic {
        self.failure
    }

    #[must_use]
    pub fn kind(&self) -> Option<DatabaseErrorKind> {
        self.database.and_then(DatabaseError::kind)
    }

    #[must_use]
    pub fn native_code(&self) -> Option<&'a str> {
        self.database.and_then(DatabaseError::native_code)
    }
}

fn cause_chain(failure: &(dyn StdError + 'static)) -> Bounded {
    let mut chain = Bounded::of_at_most(CAUSE_CHAIN_LIMIT);
    chain.push_error(failure);
    let mut reached = failure;
    for followed in 0.. {
        let Some(source) = contained(|| reached.source()) else {
            chain.push_text("\ncaused by: ");
            chain.push_text(UNAVAILABLE);
            break;
        };
        let Some(source) = source.filter(|_| !chain.truncated) else {
            break;
        };
        if followed == CAUSE_LIMIT {
            chain.truncated = true;
            break;
        }
        chain.push_text("\ncaused by: ");
        chain.push_error(source);
        reached = source;
    }
    chain
}

/// What `extract` answers, or nothing where it panicked: application code
/// runs while a failure is described, and describing one never replaces it.
fn contained<T>(extract: impl FnOnce() -> T) -> Option<T> {
    // A payload is leaked, since dropping one may panic in its turn.
    catch_unwind(AssertUnwindSafe(extract))
        .map_err(std::mem::forget)
        .ok()
}

/// Text that keeps whole characters up to its limit and refuses the rest.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Bounded {
    text: String,
    limit: usize,
    truncated: bool,
}

impl Bounded {
    const fn of_at_most(limit: usize) -> Self {
        Self {
            text: String::new(),
            limit,
            truncated: false,
        }
    }

    fn unavailable(limit: usize) -> Self {
        Self {
            text: UNAVAILABLE.to_owned(),
            ..Self::of_at_most(limit)
        }
    }

    fn push_text(&mut self, text: &str) {
        if !self.truncated {
            let kept = text.floor_char_boundary(self.limit - self.text.len());
            self.text.push_str(&text[..kept]);
            self.truncated = kept < text.len();
        }
    }

    fn push_error(&mut self, error: &dyn StdError) {
        let before = (self.text.len(), self.truncated);
        let displayed = contained(|| write!(self, "{error}"));
        let refused = matches!(displayed, Some(Err(_))) && self.truncated;
        if !refused && displayed != Some(Ok(())) {
            self.text.truncate(before.0);
            self.truncated = before.1;
            self.push_text(UNAVAILABLE);
        }
    }
}

impl fmt::Write for Bounded {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        self.push_text(text);
        if self.truncated {
            Err(fmt::Error)
        } else {
            Ok(())
        }
    }
}
