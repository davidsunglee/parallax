//! The transaction options a case spells (`m-case-format` *Root
//! configuration*): what `given.databaseOptions` configures on the root, and
//! what `when.uow` requests of each transaction a lane opens. Each placement
//! reaches its own seam with only the fields it authors, so the shipped API
//! resolves every omission.

use std::time::Duration;

use parallax::{
    AdaptiveBackoff, Concurrency, Database, IsolationLevel, RetryPolicy, ScopedDatabase, TxnOptions,
};
use parallax_core::AccessMode;
use parallax_yaml_json::{JsonValue, Mapping};

use super::Failure;
use crate::case::Case;
use crate::corpus::Unassembled;

/// The options of one case, read once from both placements.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Options {
    root: Vec<Setting>,
    requested: Option<Request>,
}

/// What `when.uow` requests: its access mode, and the options it authors.
#[derive(Debug, Clone, PartialEq)]
struct Request {
    access: AccessMode,
    settings: Vec<Setting>,
}

/// One authored option.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Setting {
    Isolation(IsolationLevel),
    Concurrency(Concurrency),
    Retry(RetryPolicy),
}

impl Setting {
    fn database(self, database: &Database) -> Database {
        match self {
            Self::Isolation(isolation) => database.with_isolation(isolation),
            Self::Concurrency(preference) => database.with_concurrency_preference(preference),
            Self::Retry(policy) => database.with_retry_policy(policy),
        }
    }

    fn scope(self, scope: &ScopedDatabase) -> ScopedDatabase {
        match self {
            Self::Isolation(isolation) => scope.with_isolation(isolation),
            Self::Concurrency(preference) => scope.with_concurrency_preference(preference),
            Self::Retry(policy) => scope.with_retry_policy(policy),
        }
    }

    fn record(self, options: TxnOptions) -> TxnOptions {
        match self {
            Self::Isolation(isolation) => options.with_isolation(isolation),
            Self::Concurrency(preference) => options.with_concurrency_preference(preference),
            Self::Retry(policy) => options.with_retry_policy(policy),
        }
    }
}

impl Options {
    /// The options `case` spells.
    pub(crate) fn of(case: &Case) -> Result<Self, Failure> {
        let root = match case.given().get("databaseOptions") {
            None => Vec::new(),
            Some(JsonValue::Mapping(fields)) => settings(fields)?,
            Some(_) => return Err(Failure::Case("databaseOptions is not a mapping".to_owned())),
        };
        let requested = match case.when().get("uow") {
            None => None,
            Some(JsonValue::Mapping(fields)) => Some(Request {
                access: match fields.get("accessMode") {
                    None => AccessMode::ReadWrite,
                    Some(JsonValue::String(mode)) if mode == "read-write" => AccessMode::ReadWrite,
                    Some(JsonValue::String(mode)) if mode == "read-only" => AccessMode::ReadOnly,
                    Some(mode) => {
                        return Err(Failure::Case(format!("no access mode is spelled {mode:?}")));
                    }
                },
                settings: settings(fields)?,
            }),
            Some(_) => return Err(Failure::Case("when.uow is not a mapping".to_owned())),
        };
        Ok(Self { root, requested })
    }

    /// `database` configured with the root's options.
    fn configure(&self, database: Database) -> Database {
        self.root
            .iter()
            .fold(database, |database, setting| setting.database(&database))
    }

    /// A scope of `database` as the endpoint's login, configured as the
    /// case's root is and taking the options `when.uow` requests.
    pub(crate) fn scope(&self, database: Database) -> ScopedDatabase {
        self.request(self.configure(database).using_database_login())
    }

    /// `scope`, whose transactions take the options `when.uow` requests.
    fn request(&self, scope: ScopedDatabase) -> ScopedDatabase {
        self.requested
            .iter()
            .flat_map(|request| &request.settings)
            .fold(scope, |scope, setting| setting.scope(&scope))
    }

    /// The access mode of the transaction `when.uow` puts a read in, or
    /// `None` where the case authors no such block and its read stands
    /// alone.
    pub(crate) fn transaction(&self) -> Option<AccessMode> {
        self.requested.as_ref().map(|request| request.access)
    }

    /// The record a transaction of this case resolves: the built-ins, under
    /// the root's options, under what `when.uow` requests.
    pub(crate) fn resolved(&self) -> TxnOptions {
        self.root
            .iter()
            .chain(self.requested.iter().flat_map(|request| &request.settings))
            .fold(TxnOptions::default(), |options, setting| {
                setting.record(options)
            })
    }
}

/// How many replays an optimistic conflict can cause in one invocation.
pub(super) fn optimistic_retries(policy: RetryPolicy) -> u32 {
    if policy.retry_optimistic_conflicts() {
        policy.max_retries()
    } else {
        0
    }
}

/// The options `fields`, a placement of `$defs/transactionOptions`, authors.
fn settings(fields: &Mapping) -> Result<Vec<Setting>, Failure> {
    let isolation = fields
        .get("isolation")
        .map(|isolation| match isolation {
            JsonValue::String(level) if level == "read-committed" => {
                Ok(IsolationLevel::ReadCommitted)
            }
            JsonValue::String(level) if level == "repeatable-read" => {
                Ok(IsolationLevel::RepeatableRead)
            }
            JsonValue::String(level) if level == "serializable" => Ok(IsolationLevel::Serializable),
            level => Err(format!("no isolation level is spelled {level:?}")),
        })
        .transpose()?
        .map(Setting::Isolation);
    let concurrency = fields
        .get("concurrency")
        .map(|preference| match preference {
            JsonValue::String(preference) if preference == "optimistic" => {
                Ok(Concurrency::Optimistic)
            }
            JsonValue::String(preference) if preference == "locking" => Ok(Concurrency::Locking),
            preference => Err(format!(
                "no concurrency preference is spelled {preference:?}"
            )),
        })
        .transpose()?
        .map(Setting::Concurrency);
    let retry = fields
        .get("retry")
        .map(retry_policy)
        .transpose()?
        .map(Setting::Retry);
    Ok([isolation, concurrency, retry]
        .into_iter()
        .flatten()
        .collect())
}

/// The Retry Policy `policy` spells, its omitted fields at their built-in
/// values (`$defs/retryPolicy`).
fn retry_policy(policy: &JsonValue) -> Result<RetryPolicy, Failure> {
    let JsonValue::Mapping(policy) = policy else {
        return Err(Failure::Case("a retry policy is not a mapping".to_owned()));
    };
    let built_in = RetryPolicy::default();
    let max_retries = match policy.get("maxRetries") {
        None => built_in.max_retries(),
        Some(JsonValue::Integer(bound)) => bound
            .as_i64()
            .and_then(|bound| u32::try_from(bound).ok())
            .ok_or_else(|| format!("maxRetries {bound} is no bound"))?,
        Some(bound) => return Err(Failure::Case(format!("maxRetries {bound:?} is no bound"))),
    };
    let backoff = match policy.get("backoff") {
        None => built_in.backoff(),
        Some(JsonValue::Mapping(backoff)) => AdaptiveBackoff::new(
            seconds(backoff, "baseDelay")?.unwrap_or(built_in.backoff().base_delay()),
            seconds(backoff, "maxDelay")?.unwrap_or(built_in.backoff().max_delay()),
        )?,
        Some(_) => return Err(Failure::Case("a backoff is not a mapping".to_owned())),
    };
    let enabled = |field: &str, default| match policy.get(field) {
        None => Ok(default),
        Some(JsonValue::Bool(value)) => Ok(*value),
        Some(_) => Err(format!("{field} is not a boolean")),
    };
    Ok(RetryPolicy::new(max_retries)
        .with_backoff(backoff)
        .with_retry_deadlocks(enabled("retryDeadlocks", built_in.retry_deadlocks())?)
        .with_retry_optimistic_conflicts(enabled(
            "retryOptimisticConflicts",
            built_in.retry_optimistic_conflicts(),
        )?)
        .with_retry_temporal_conflicts(enabled(
            "retryTemporalConflicts",
            built_in.retry_temporal_conflicts(),
        )?)
        .with_retry_exclusion_conflicts(enabled(
            "retryExclusionConflicts",
            built_in.retry_exclusion_conflicts(),
        )?))
}

/// The delay `backoff` authors at `field`, in seconds.
fn seconds(backoff: &Mapping, field: &str) -> Result<Option<Duration>, Unassembled> {
    let seconds = match backoff.get(field) {
        None => return Ok(None),
        Some(JsonValue::Integer(seconds)) => seconds.to_string().parse::<f64>().ok(),
        Some(JsonValue::Float(seconds)) => Some(seconds.to_f64()),
        Some(_) => None,
    };
    seconds
        .and_then(|seconds| Duration::try_from_secs_f64(seconds).ok())
        .map(Some)
        .ok_or_else(|| format!("a backoff's {field} is no delay"))
}

#[cfg(test)]
#[path = "options/tests.rs"]
mod tests;
