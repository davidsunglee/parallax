//! What the binding page declares: its manifest's `unclaimed` list, the four
//! §7 relations and each §8 artifact's dependencies.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::Deserialize;

use super::InputError;
use super::markdown::{self, Table};
use super::scope::Scope;

const MODULE_HEADER: [&str; 2] = ["Behavioral module", "Enforcement scope"];
const GRANT_HEADER: [&str; 2] = [
    "Enforcement scope",
    "Allowed direct first-party dependencies",
];
const RESTRICTED_HEADER: [&str; 2] = ["Restricted external package", "Granted enforcement scopes"];
const CHILD_HEADER: [&str; 3] = [
    "Child enforcement scope",
    "Parent enforcement scope",
    "Import policy",
];
const ARTIFACT_COLUMN: &str = "Artifact/package";
const ARTIFACT_DEPENDENCIES_COLUMN: &str = "Depends on artifacts";
const EXTERNAL_DEPENDENCIES_COLUMN: &str = "External runtime dependencies";

/// The closed import-policy vocabulary.
const ORDINARY: &str = "ordinary";

/// The binding page's topology declarations.
#[derive(Debug)]
pub(crate) struct Declarations {
    /// Each behavioral module's owning scope.
    pub(crate) modules: BTreeMap<String, Scope>,
    /// Each second-table row: a scope's supplement to its modules' edges.
    pub(crate) grants: BTreeMap<Scope, BTreeSet<Scope>>,
    /// Each restricted external package, by import name, and its grantees.
    pub(crate) restricted: BTreeMap<String, BTreeSet<Scope>>,
    /// Each child scope and its parent. `ordinary` is the only policy.
    pub(crate) children: BTreeMap<Scope, Scope>,
    /// Each artifact's package name and the dependencies its manifest declares.
    pub(crate) artifacts: BTreeMap<String, ArtifactRow>,
    /// The slice the manifest names.
    pub(crate) slice: String,
    /// The manifest's `unclaimed` entries.
    pub(crate) unclaimed: BTreeSet<String>,
}

/// The dependencies one §8 row lists, by package name.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ArtifactRow {
    pub(crate) artifacts: BTreeSet<String>,
    pub(crate) externals: BTreeSet<String>,
}

fn refuse<T>(reason: impl Into<String>) -> Result<T, InputError> {
    Err(InputError::new(reason))
}

#[derive(Deserialize)]
struct Manifest {
    slice: String,
    #[serde(default)]
    unclaimed: Vec<String>,
}

fn manifest(text: &str) -> Result<Manifest, InputError> {
    match markdown::fenced_blocks(text, "language-binding").as_slice() {
        [block] => serde_json::from_str::<Manifest>(block)
            .or_else(|error| refuse(format!("the binding manifest is unreadable: {error}"))),
        blocks => refuse(format!(
            "the page holds {} `language-binding` manifests rather than one",
            blocks.len()
        )),
    }
}

/// The one table in `section` whose header is `header`.
fn table<'t>(tables: &'t [Table], header: &[&str], section: &str) -> Result<&'t Table, InputError> {
    let matching: Vec<&Table> = tables
        .iter()
        .filter(|table| table.header == header)
        .collect();
    match matching.as_slice() {
        [table] => table
            .rows
            .iter()
            .all(|row| row.len() == header.len())
            .then_some(*table)
            .ok_or_else(|| {
                InputError::new(format!(
                    "a row of the {section} `{}` table has the wrong number of cells",
                    header[0]
                ))
            }),
        found => refuse(format!(
            "{section} holds {} tables headed `{}` rather than one",
            found.len(),
            header.join(" | ")
        )),
    }
}

fn scope_cell(cell: &str) -> Result<Scope, InputError> {
    markdown::name(cell)
        .and_then(|name| Scope::parse(&name))
        .map_or_else(
            || refuse(format!("`{cell}` names no single enforcement scope")),
            Ok,
        )
}

fn scope_list(cell: &str) -> Result<BTreeSet<Scope>, InputError> {
    markdown::names(cell)
        .ok_or_else(|| InputError::new(format!("`{cell}` is not a list of names or `(none)`")))?
        .iter()
        .map(|name| {
            Scope::parse(name)
                .ok_or_else(|| InputError::new(format!("`{name}` is no enforcement scope")))
        })
        .collect()
}

/// Each row's key and value, refusing a key two rows declare.
fn keyed<K: Ord + fmt::Display, V>(
    mut rows: impl Iterator<Item = Result<(K, V), InputError>>,
    table: &str,
) -> Result<BTreeMap<K, V>, InputError> {
    rows.try_fold(BTreeMap::new(), |mut map, row| {
        let (key, value) = row?;
        if map.contains_key(&key) {
            return refuse(format!("the `{table}` table declares `{key}` twice"));
        }
        map.insert(key, value);
        Ok(map)
    })
}

fn modules(table: &Table) -> Result<BTreeMap<String, Scope>, InputError> {
    keyed(
        table.rows.iter().map(|row| {
            let module = markdown::name(&row[0])
                .filter(|module| module.starts_with("m-"))
                .ok_or_else(|| {
                    InputError::new(format!("`{}` names no behavioral module", row[0]))
                })?;
            Ok((module, scope_cell(&row[1])?))
        }),
        MODULE_HEADER[0],
    )
}

fn grants(table: &Table) -> Result<BTreeMap<Scope, BTreeSet<Scope>>, InputError> {
    keyed(
        table
            .rows
            .iter()
            .map(|row| Ok((scope_cell(&row[0])?, scope_list(&row[1])?))),
        GRANT_HEADER[0],
    )
}

fn restricted(table: &Table) -> Result<BTreeMap<String, BTreeSet<Scope>>, InputError> {
    keyed(
        table.rows.iter().map(|row| {
            let package = markdown::name(&row[0])
                .filter(|package| Scope::parse(package).is_some_and(|scope| !scope.is_child()))
                .ok_or_else(|| InputError::new(format!("`{}` names no import name", row[0])))?;
            let grantees = scope_list(&row[1])?;
            // A manifest is what declares a package, so a grant is checked at
            // crate grain and cannot name a module path.
            if let Some(child) = grantees.iter().find(|grantee| grantee.is_child()) {
                return refuse(format!(
                    "`{package}` is granted to the module path `{child}`; a grant names a crate"
                ));
            }
            Ok((package, grantees))
        }),
        RESTRICTED_HEADER[0],
    )
}

fn children(table: &Table) -> Result<BTreeMap<Scope, Scope>, InputError> {
    keyed(
        table.rows.iter().map(|row| {
            let child = scope_cell(&row[0])?;
            let parent = scope_cell(&row[1])?;
            if !child.is_child() || child == parent || !parent.contains(&child) {
                return refuse(format!("`{child}` is not a module path inside `{parent}`"));
            }
            if row[2] != ORDINARY {
                return refuse(format!(
                    "`{child}` declares the import policy `{}`; the vocabulary is `{ORDINARY}`",
                    row[2]
                ));
            }
            Ok((child, parent))
        }),
        CHILD_HEADER[0],
    )
}

fn artifacts(tables: &[Table]) -> Result<BTreeMap<String, ArtifactRow>, InputError> {
    let matching: Vec<&Table> = tables
        .iter()
        .filter(|table| {
            table
                .header
                .first()
                .is_some_and(|cell| cell == ARTIFACT_COLUMN)
        })
        .collect();
    let [table] = matching.as_slice() else {
        return refuse(format!(
            "§8 holds {} tables headed `{ARTIFACT_COLUMN}` rather than one",
            matching.len()
        ));
    };
    let column = |name: &str| {
        table
            .header
            .iter()
            .position(|cell| cell == name)
            .ok_or_else(|| InputError::new(format!("§8 has no `{name}` column")))
    };
    let (artifacts, externals) = (
        column(ARTIFACT_DEPENDENCIES_COLUMN)?,
        column(EXTERNAL_DEPENDENCIES_COLUMN)?,
    );
    keyed(
        table.rows.iter().map(|row| {
            let artifact = row
                .first()
                .and_then(|cell| markdown::leading_name(cell))
                .ok_or_else(|| InputError::new(format!("a §8 row names no artifact: {row:?}")))?;
            let list = |index: usize, name: &str| {
                row.get(index)
                    .and_then(|cell| markdown::names(cell))
                    .map(|names| names.into_iter().collect())
                    .ok_or_else(|| {
                        InputError::new(format!(
                            "`{artifact}` lists its `{name}` as no list of names or `(none)`"
                        ))
                    })
            };
            Ok((
                artifact.clone(),
                ArtifactRow {
                    artifacts: list(artifacts, ARTIFACT_DEPENDENCIES_COLUMN)?,
                    externals: list(externals, EXTERNAL_DEPENDENCIES_COLUMN)?,
                },
            ))
        }),
        ARTIFACT_COLUMN,
    )
}

impl Declarations {
    /// The declarations the binding page `text` makes.
    pub(crate) fn parse(text: &str) -> Result<Self, InputError> {
        let source = markdown::section(text, "7.")
            .ok_or_else(|| InputError::new("the page has no §7".to_owned()))?;
        let artifact = markdown::section(text, "8.")
            .ok_or_else(|| InputError::new("the page has no §8".to_owned()))?;
        let source_tables = markdown::tables(source);
        let Manifest { slice, unclaimed } = manifest(text)?;
        let declarations = Self {
            modules: modules(table(&source_tables, &MODULE_HEADER, "§7")?)?,
            grants: grants(table(&source_tables, &GRANT_HEADER, "§7")?)?,
            restricted: restricted(table(&source_tables, &RESTRICTED_HEADER, "§7")?)?,
            children: children(table(&source_tables, &CHILD_HEADER, "§7")?)?,
            artifacts: artifacts(&markdown::tables(artifact))?,
            slice,
            unclaimed: unclaimed.into_iter().collect(),
        };
        declarations.refuse_undeclared_children()?;
        declarations.refuse_ungranted_scopes()?;
        Ok(declarations)
    }

    /// Every scope the four relations name.
    pub(crate) fn scopes(&self) -> BTreeSet<&Scope> {
        self.modules
            .values()
            .chain(self.grants.keys())
            .chain(self.grants.values().flatten())
            .chain(self.restricted.values().flatten())
            .chain(self.children.keys())
            .chain(self.children.values())
            .collect()
    }

    /// A module path is a scope only where the fourth relation declares it, and
    /// a parent only where some relation names it.
    fn refuse_undeclared_children(&self) -> Result<(), InputError> {
        let named: BTreeSet<&Scope> = self
            .modules
            .values()
            .chain(self.grants.keys())
            .chain(self.children.keys())
            .collect();
        if let Some(parent) = self
            .children
            .values()
            .find(|parent| !named.contains(parent))
        {
            return refuse(format!(
                "the parent scope `{parent}` is declared nowhere else"
            ));
        }
        self.scopes()
            .into_iter()
            .find(|scope| scope.is_child() && !self.children.contains_key(scope))
            .map_or(Ok(()), |scope| {
                refuse(format!(
                    "the module path `{scope}` is no declared child scope"
                ))
            })
    }

    /// Every scope states its grant, the empty one included, since an omitted
    /// row would read as the empty grant.
    fn refuse_ungranted_scopes(&self) -> Result<(), InputError> {
        self.scopes()
            .into_iter()
            .find(|scope| !self.grants.contains_key(scope))
            .map_or(Ok(()), |scope| {
                refuse(format!(
                    "`{scope}` has no row in the `{}` table; a scope granting nothing states `(none)`",
                    GRANT_HEADER[0]
                ))
            })
    }

    /// The modules `scope` owns, nested scopes' excluded.
    pub(crate) fn modules_of<'d>(&'d self, scope: &'d Scope) -> impl Iterator<Item = &'d str> {
        self.modules
            .iter()
            .filter(move |(_, owner)| *owner == scope)
            .map(|(module, _)| module.as_str())
    }

    /// The declared child scopes of `krate`'s crate.
    pub(crate) fn children_of<'d>(&'d self, krate: &'d Scope) -> impl Iterator<Item = &'d Scope> {
        self.children
            .keys()
            .filter(move |child| child.crate_scope() == *krate)
    }

    /// The most specific declared scope of `krate`'s crate holding the module
    /// at `path`: a child scope, or the crate-wide scope.
    pub(crate) fn resolve(&self, krate: &Scope, path: &[String]) -> Scope {
        self.children_of(krate)
            .filter(|child| path.starts_with(child.path()))
            .max_by_key(|child| child.path().len())
            .cloned()
            .unwrap_or_else(|| krate.clone())
    }
}

#[cfg(test)]
mod tests;
