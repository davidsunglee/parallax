//! The actor a case's work runs for and the transaction options it spells
//! (`m-case-format` *Root configuration*): what `given.databaseOptions`
//! configures on the root, and what `when.uow` requests of each transaction the
//! case opens. Each placement reaches its own seam with only the fields it
//! authors, so the shipped API resolves every omission.

use std::collections::BTreeSet;
use std::time::Duration;

use parallax::{
    AdaptiveBackoff, Concurrency, Database, DomainModel, IsolationLevel, RetryPolicy,
    ScopedDatabase, TxnOptions,
};
use parallax_core::{AccessMode, ResolvedBinding, ResolvedTable};
use parallax_fixture_db::{QUOTED_ROLE, TENANT_ROLE, TestDatabase};
use parallax_postgres::{PostgresEndpoint, PostgresRole};
use parallax_yaml_json::{JsonValue, Mapping};

use crate::case::Case;
use crate::corpus::Unassembled;
use crate::grade::canonical;
use crate::json::{self, index, member, only, text};

/// The options of one case, read once from both placements.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Options {
    actor: Actor,
    root: Vec<Setting>,
    requested: Option<Request>,
    resolved: TxnOptions,
}

/// Whom work runs for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Actor {
    /// The endpoint's own login.
    DatabaseLogin,
    /// A subject, whose work runs as the role an authorization fixture names.
    Principal { subject: String, role: &'static str },
}

impl Actor {
    /// The actor `fields`, a case's `when` or a joining step, selects, where it
    /// selects one.
    fn of(fields: &Mapping) -> Result<Option<Self>, Unassembled> {
        let identity = fields.get("actorIdentity");
        let fixture = fields.get("databaseAuthorization");
        if identity.is_none() && fixture.is_none() {
            return Ok(None);
        }
        if let Some(JsonValue::Mapping(identity)) = identity {
            only(identity, &["kind", "value"], "actorIdentity")?;
        }
        let stated = |name| identity.and_then(|identity| member(identity, name));
        let role = match fixture.map(|fixture| text(Some(fixture))) {
            Some("role-a") => Some(TENANT_ROLE),
            Some("role-b") => Some(QUOTED_ROLE),
            Some(_) => return Err(format!("no role answers to {fixture:?}")),
            None => None,
        };
        match (text(stated("kind")), stated("value"), role) {
            ("database-login", None, None) => Ok(Some(Self::DatabaseLogin)),
            ("subject", Some(JsonValue::String(subject)), Some(role)) => {
                let subject = subject.clone();
                Ok(Some(Self::Principal { subject, role }))
            }
            _ => Err(format!("no actor is spelled {identity:?} with {fixture:?}")),
        }
    }

    /// The endpoint the actor's work reaches `database` through. A principal's is
    /// of a login that may read or write no table of `model` itself, and its role
    /// may, so work that ran as another role would be refused.
    pub(crate) async fn endpoint(
        &self,
        database: &TestDatabase,
        (model, resolved): (&DomainModel, &ResolvedBinding),
    ) -> PostgresEndpoint {
        let Self::Principal { role, .. } = self else {
            return database.endpoint();
        };
        let tables = model.entities().filter_map(|entity| resolved.table(entity));
        let schemas: BTreeSet<_> = tables.flat_map(ResolvedTable::qualifier).collect();
        for schema in schemas {
            database.grant_tables(schema, role).await;
        }
        database.application_endpoint()
    }

    /// A scope of `database` whose work runs for the actor.
    fn scope(&self, database: &Database) -> Result<ScopedDatabase, parallax::Error> {
        match self {
            Self::DatabaseLogin => Ok(database.using_database_login()),
            Self::Principal { subject, role } => {
                database.using_principal(subject, PostgresRole::new(role)?)
            }
        }
    }
}

/// What `when.uow` requests: its access mode, and the options it authors.
#[derive(Debug, Clone, PartialEq)]
struct Request {
    access: AccessMode,
    settings: Vec<Setting>,
}

impl Request {
    /// What `fields`, a case's `when.uow` or a joining step, requests of an
    /// invocation whose access mode is `access` where they name none.
    fn of(fields: &Mapping, access: AccessMode) -> Result<Self, Unassembled> {
        let access = access_mode(fields)?.unwrap_or(access);
        if access == AccessMode::ReadOnly && fields.get("concurrency").is_some() {
            return Err("a read-only invocation requests no concurrency preference".to_owned());
        }
        Ok(Self {
            access,
            settings: settings(fields)?,
        })
    }
}

/// The options a root and an invocation alike may author.
const OPTIONS: [&str; 3] = ["isolation", "concurrency", "retry"];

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

    fn name(self) -> &'static str {
        match self {
            Self::Isolation(_) => "isolation level",
            Self::Concurrency(_) => "concurrency preference",
            Self::Retry(_) => "retry policy",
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
    pub(crate) fn of(case: &Case) -> Result<Self, Unassembled> {
        let root = match case.given().get("databaseOptions") {
            None => Vec::new(),
            Some(JsonValue::Mapping(fields)) => {
                only(fields, &OPTIONS, "databaseOptions")?;
                settings(fields)?
            }
            Some(_) => return Err("databaseOptions is not a mapping".to_owned()),
        };
        let requested = match case.when().get("uow") {
            None => None,
            Some(JsonValue::Mapping(fields)) => {
                only(
                    fields,
                    &[&["accessMode"], &OPTIONS[..]].concat(),
                    "when.uow",
                )?;
                Some(Request::of(fields, AccessMode::ReadWrite)?)
            }
            Some(_) => return Err("when.uow is not a mapping".to_owned()),
        };
        let actor = Actor::of(case.when())?.unwrap_or(Actor::DatabaseLogin);
        let requests = requested.iter().flat_map(|request| &request.settings);
        let resolved = root
            .iter()
            .chain(requests)
            .fold(TxnOptions::default(), |options, setting| {
                setting.record(options)
            });
        Ok(Self {
            actor,
            root,
            requested,
            resolved,
        })
    }

    /// `database` configured with the root's options.
    fn configure(&self, database: Database) -> Database {
        self.root
            .iter()
            .fold(database, |database, setting| setting.database(&database))
    }

    pub(crate) fn actor(&self) -> &Actor {
        &self.actor
    }

    /// A scope of `database` for the case's actor, configured as the case's
    /// root is and taking the options `when.uow` requests.
    pub(crate) fn scope(&self, database: Database) -> Result<ScopedDatabase, parallax::Error> {
        let scope = self.actor.scope(&self.configure(database))?;
        Ok(self.request(scope))
    }

    /// Holds each selector `step`, a joining call, states to what a transaction
    /// of this case was opened with, which is all a join by the transaction's own
    /// context can select. One it omits it inherits.
    pub(crate) fn joined_by(&self, step: &Mapping) -> Result<(), Unassembled> {
        let access = self.transaction().unwrap_or(AccessMode::ReadWrite);
        let requested = Request::of(step, access)?;
        let mut other = requested
            .settings
            .iter()
            .filter(|setting| setting.record(self.resolved.clone()) != self.resolved);
        let selected = if Actor::of(step)?.is_some_and(|actor| actor != self.actor) {
            "actor"
        } else if requested.access != access {
            "access mode"
        } else if let Some(setting) = other.next() {
            setting.name()
        } else {
            return Ok(());
        };
        Err(format!(
            "passing a context selects no other {selected}, which a join states"
        ))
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
    pub(crate) fn resolved(&self) -> &TxnOptions {
        &self.resolved
    }
}

/// How many replays an optimistic conflict can cause in one invocation.
pub(crate) fn optimistic_retries(policy: RetryPolicy) -> u32 {
    if policy.retry_optimistic_conflicts() {
        policy.max_retries()
    } else {
        0
    }
}

/// The access mode `fields`, a case's `when.uow` or a joining step, states.
fn access_mode(fields: &Mapping) -> Result<Option<AccessMode>, Unassembled> {
    match fields.get("accessMode") {
        None => Ok(None),
        Some(JsonValue::String(mode)) if mode == "read-write" => Ok(Some(AccessMode::ReadWrite)),
        Some(JsonValue::String(mode)) if mode == "read-only" => Ok(Some(AccessMode::ReadOnly)),
        Some(mode) => Err(format!("no access mode is spelled {mode:?}")),
    }
}

/// The options `fields`, a placement of `$defs/transactionOptions`, authors.
fn settings(fields: &Mapping) -> Result<Vec<Setting>, Unassembled> {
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
fn retry_policy(policy: &JsonValue) -> Result<RetryPolicy, Unassembled> {
    let JsonValue::Mapping(policy) = policy else {
        return Err("a retry policy is not a mapping".to_owned());
    };
    let fields = [
        "maxRetries",
        "retryDeadlocks",
        "retryOptimisticConflicts",
        "retryTemporalConflicts",
        "retryExclusionConflicts",
        "backoff",
    ];
    only(policy, &fields, "a retry policy")?;
    let built_in = RetryPolicy::default();
    let max_retries = match policy.get("maxRetries") {
        None => built_in.max_retries(),
        Some(bound) => index(Some(&canonical(bound)))
            .and_then(|bound| u32::try_from(bound).ok())
            .ok_or_else(|| format!("maxRetries {bound:?} is no bound"))?,
    };
    let backoff = match policy.get("backoff") {
        None => built_in.backoff(),
        Some(JsonValue::Mapping(backoff)) => {
            only(backoff, &["baseDelay", "maxDelay"], "a backoff")?;
            AdaptiveBackoff::new(
                seconds(backoff, "baseDelay")?.unwrap_or(built_in.backoff().base_delay()),
                seconds(backoff, "maxDelay")?.unwrap_or(built_in.backoff().max_delay()),
            )
            .map_err(|error| error.to_string())?
        }
        Some(_) => return Err("a backoff is not a mapping".to_owned()),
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

/// The delay `backoff` authors at `field`, in seconds. One finer than a policy
/// holds is refused, since it would compare equal to another.
fn seconds(backoff: &Mapping, field: &str) -> Result<Option<Duration>, Unassembled> {
    let seconds = match backoff.get(field) {
        None => return Ok(None),
        Some(JsonValue::Integer(seconds)) => seconds.to_string().parse::<f64>().ok(),
        Some(JsonValue::Float(seconds)) => Some(seconds.to_f64()),
        Some(_) => None,
    };
    seconds
        .and_then(|seconds| {
            let delay = Duration::try_from_secs_f64(seconds).ok()?;
            let held = json::seconds(delay).total_cmp(&seconds).is_eq();
            held.then_some(delay)
        })
        .map(Some)
        .ok_or_else(|| format!("a backoff's {field} is no delay"))
}

#[cfg(test)]
mod tests;
