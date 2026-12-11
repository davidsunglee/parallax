//! Database Binding: where one deployment places a model's tables and
//! sequences, and the offline resolution that places every mapping owner and
//! every logical allocator of a model or refuses.

use std::collections::{BTreeMap, HashMap};
use std::fmt;

use crate::dialect::Dialect;
use crate::model::{DomainModel, EntityId, EntityIdentity, EntityMetadata, KeySequence};
use crate::neutral_type::NeutralType;

/// A location's qualifier: the components that place a table or a sequence,
/// in the backend's order, each a raw identifier.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Location(Vec<String>);

impl Location {
    #[must_use]
    pub fn new(components: Vec<String>) -> Self {
        Self(components)
    }
}

/// One mapping owner's override: a location, a table name, or both.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TableOverride {
    location: Option<Location>,
    table: Option<String>,
}

impl TableOverride {
    #[must_use]
    pub fn new(location: Option<Location>, table: Option<String>) -> Self {
        Self { location, table }
    }
}

/// One logical allocator's override: a location, a sequence name, or both.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SequenceOverride {
    location: Option<Location>,
    sequence: Option<String>,
}

impl SequenceOverride {
    #[must_use]
    pub fn new(location: Option<Location>, sequence: Option<String>) -> Self {
        Self { location, sequence }
    }
}

/// A binding for one backend, normalized: each map in canonical order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Binding {
    backend: &'static Dialect,
    /// The name of the location's one component in the binding document.
    component: &'static str,
    default: Option<Location>,
    namespaces: BTreeMap<String, Location>,
    entities: BTreeMap<EntityIdentity, TableOverride>,
    sequences: BTreeMap<String, SequenceOverride>,
}

impl Binding {
    /// The binding for `backend`, whose locations' component is named
    /// `component` in its document.
    #[must_use]
    pub fn new(
        backend: &'static Dialect,
        component: &'static str,
        default: Option<Location>,
        namespaces: impl IntoIterator<Item = (String, Location)>,
        entities: impl IntoIterator<Item = (EntityIdentity, TableOverride)>,
        sequences: impl IntoIterator<Item = (String, SequenceOverride)>,
    ) -> Self {
        Self {
            backend,
            component,
            default,
            namespaces: namespaces.into_iter().collect(),
            entities: entities.into_iter().collect(),
            sequences: sequences.into_iter().collect(),
        }
    }
}

/// Which stage refused a binding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BindingPhase {
    /// The binding's own shape.
    Definition,
    /// The binding against a model.
    Resolution,
}

/// One problem a binding has: its code, the document path it sits at, and
/// the paths of the other entries it involves.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct BindingIssue {
    path: Vec<String>,
    code: &'static str,
    related: Vec<Vec<String>>,
}

impl BindingIssue {
    fn new(code: &'static str, path: Vec<String>) -> Self {
        Self {
            path,
            code,
            related: Vec::new(),
        }
    }

    #[must_use]
    pub fn code(&self) -> &'static str {
        self.code
    }

    #[must_use]
    pub fn path(&self) -> &[String] {
        &self.path
    }

    #[must_use]
    pub fn related(&self) -> &[Vec<String>] {
        &self.related
    }
}

/// A binding refused with every issue it has, in path order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindingRefusal {
    phase: BindingPhase,
    issues: Vec<BindingIssue>,
}

impl BindingRefusal {
    #[must_use]
    pub fn phase(&self) -> BindingPhase {
        self.phase
    }

    #[must_use]
    pub fn issues(&self) -> &[BindingIssue] {
        &self.issues
    }
}

impl fmt::Display for BindingRefusal {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let issues: Vec<String> = self
            .issues
            .iter()
            .map(|issue| format!("{} at ({})", issue.code, issue.path.join(", ")))
            .collect();
        write!(formatter, "the binding is refused: {}", issues.join("; "))
    }
}

impl std::error::Error for BindingRefusal {}

/// One mapping owner's physical table: its qualifier, its local name, and
/// its reference in SQL, each component quoted alone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedTable {
    qualifier: Vec<String>,
    name: String,
    reference: String,
}

impl ResolvedTable {
    #[must_use]
    pub fn qualifier(&self) -> &[String] {
        &self.qualifier
    }

    /// The raw local name, unqualified and unquoted.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The qualified reference every statement naming the table reads.
    #[must_use]
    pub fn sql_reference(&self) -> &str {
        &self.reference
    }
}

/// One logical allocator's physical sequence: its qualifier, its local
/// name, and its reference in SQL, each component quoted alone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedSequence {
    qualifier: Vec<String>,
    name: String,
    reference: String,
}

impl ResolvedSequence {
    #[must_use]
    pub fn qualifier(&self) -> &[String] {
        &self.qualifier
    }

    /// The raw local name, unqualified and unquoted.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The qualified reference a statement names the sequence by.
    #[must_use]
    pub fn sql_reference(&self) -> &str {
        &self.reference
    }
}

/// A binding placed over a model: each mapping owner's physical table and
/// each logical allocator's physical sequence.
#[derive(Debug, Clone)]
pub struct ResolvedBinding {
    dialect: &'static Dialect,
    tables: HashMap<EntityId, ResolvedTable>,
    sequences: HashMap<String, ResolvedSequence>,
}

impl ResolvedBinding {
    /// The dialect every reference is quoted in.
    #[must_use]
    pub fn dialect(&self) -> &'static Dialect {
        self.dialect
    }

    /// The physical table `entity` owns, if it owns one.
    #[must_use]
    pub fn table(&self, entity: EntityMetadata<'_>) -> Option<&ResolvedTable> {
        self.tables.get(&entity.id())
    }

    /// The physical sequence the logical allocator `allocator` is placed at.
    #[must_use]
    pub fn sequence(&self, allocator: &str) -> Option<&ResolvedSequence> {
        self.sequences.get(allocator)
    }
}

/// The longest identifier component Postgres keeps whole, in bytes.
const MAX_IDENTIFIER_BYTES: usize = 63;

fn path(segments: &[&str]) -> Vec<String> {
    segments.iter().map(|&segment| segment.to_owned()).collect()
}

fn refused(phase: BindingPhase, mut issues: Vec<BindingIssue>) -> Result<(), BindingRefusal> {
    issues.sort();
    issues.dedup();
    if issues.is_empty() {
        Ok(())
    } else {
        Err(BindingRefusal { phase, issues })
    }
}

impl Binding {
    /// Every place a location of this binding is written, with its path.
    fn locations(&self) -> impl Iterator<Item = (Vec<String>, &Location)> {
        let component = self.component;
        let default = self
            .default
            .iter()
            .map(move |location| (path(&["default", component]), location));
        let namespaces = self.namespaces.iter().map(move |(namespace, location)| {
            (path(&["namespaces", namespace, component]), location)
        });
        let entities = self.entities.iter().filter_map(move |(identity, entry)| {
            entry.location.as_ref().map(|location| {
                (
                    path(&["entities", &identity.to_string(), component]),
                    location,
                )
            })
        });
        let sequences = self.sequences.iter().filter_map(move |(allocator, entry)| {
            entry
                .location
                .as_ref()
                .map(|location| (path(&["sequences", allocator, component]), location))
        });
        default.chain(namespaces).chain(entities).chain(sequences)
    }

    /// The issues of the binding's own shape.
    fn definition(&self) -> Result<(), BindingRefusal> {
        let empty_locations = self
            .locations()
            .filter(|(_, location)| location.0.iter().any(String::is_empty))
            .map(|(path, _)| BindingIssue::new("binding-identifier-invalid", path));
        let empty_tables = self.entities.iter().filter_map(|(identity, entry)| {
            entry
                .table
                .as_ref()
                .filter(|table| table.is_empty())
                .map(|_| {
                    BindingIssue::new(
                        "binding-identifier-invalid",
                        path(&["entities", &identity.to_string(), "table"]),
                    )
                })
        });
        let empty_sequences = self.sequences.iter().filter_map(|(allocator, entry)| {
            entry
                .sequence
                .as_ref()
                .filter(|sequence| sequence.is_empty())
                .map(|_| {
                    BindingIssue::new(
                        "binding-identifier-invalid",
                        path(&["sequences", allocator, "sequence"]),
                    )
                })
        });
        let sequence_keys = self
            .sequences
            .keys()
            .filter(|allocator| allocator.is_empty())
            .map(|allocator| {
                BindingIssue::new(
                    "binding-sequence-key-invalid",
                    path(&["sequences", allocator]),
                )
            });
        let namespace_keys = self
            .namespaces
            .keys()
            .filter(|namespace| {
                !EntityIdentity::from_strings(Some((*namespace).clone()), "E".to_owned())
                    .is_canonical()
            })
            .map(|namespace| {
                BindingIssue::new(
                    "binding-namespace-key-invalid",
                    path(&["namespaces", namespace]),
                )
            });
        let entity_keys = self
            .entities
            .keys()
            .filter(|identity| !identity.is_canonical())
            .map(|identity| {
                BindingIssue::new(
                    "binding-entity-key-invalid",
                    path(&["entities", &identity.to_string()]),
                )
            });
        refused(
            BindingPhase::Definition,
            empty_locations
                .chain(empty_tables)
                .chain(empty_sequences)
                .chain(namespace_keys)
                .chain(entity_keys)
                .chain(sequence_keys)
                .collect(),
        )
    }
}

/// Places every mapping owner and every logical allocator of `model` as
/// `binding` says.
///
/// # Errors
///
/// [`BindingRefusal`] holds every issue of the binding's own shape, or else
/// every issue of placing the model.
pub fn resolve(binding: &Binding, model: &DomainModel) -> Result<ResolvedBinding, BindingRefusal> {
    binding.definition()?;
    let owners: Vec<EntityMetadata<'_>> = model
        .entities()
        .filter(EntityMetadata::owns_table)
        .collect();
    let unknown_entities = binding.entities.keys().filter_map(|identity| {
        let entry = path(&["entities", &identity.to_string()]);
        match model.entity(identity) {
            None => Some(BindingIssue::new("binding-entity-unknown", entry)),
            Some(entity) if !entity.owns_table() => {
                Some(BindingIssue::new("binding-entity-owns-no-table", entry))
            }
            Some(_) => None,
        }
    });
    let unknown_namespaces = binding
        .namespaces
        .keys()
        .filter(|namespace| {
            !model
                .entities()
                .any(|entity| entity.identity().namespace() == Some(namespace.as_str()))
        })
        .map(|namespace| {
            BindingIssue::new(
                "binding-namespace-unknown",
                path(&["namespaces", namespace]),
            )
        });
    let placed: Vec<Result<(EntityMetadata<'_>, ResolvedTable), Vec<BindingIssue>>> = owners
        .iter()
        .map(|&owner| place(binding, owner).map(|table| (owner, table)))
        .collect();
    let mut holders: HashMap<(&[String], &str), &EntityIdentity> = HashMap::new();
    let collisions: Vec<BindingIssue> = placed
        .iter()
        .filter_map(|placed| placed.as_ref().ok())
        .filter_map(|(owner, table)| {
            holders
                .insert((&table.qualifier, &table.name), owner.identity())
                .map(|earlier| BindingIssue {
                    related: vec![path(&["entities", &earlier.to_string()])],
                    ..BindingIssue::new(
                        "binding-table-collision",
                        path(&["entities", &owner.identity().to_string()]),
                    )
                })
        })
        .collect();
    let unplaced = placed
        .iter()
        .filter_map(|placed| placed.as_ref().err())
        .flatten()
        .cloned();
    let sequences = sequence_issues(binding, model, &holders);
    refused(
        BindingPhase::Resolution,
        unknown_entities
            .chain(unknown_namespaces)
            .chain(sequences.unknown)
            .chain(unplaced)
            .chain(sequences.unplaced)
            .chain(collisions)
            .chain(sequences.collisions)
            .collect(),
    )?;
    Ok(ResolvedBinding {
        dialect: binding.backend,
        tables: placed
            .into_iter()
            .flatten()
            .map(|(owner, table)| (owner.id(), table))
            .collect(),
        sequences: sequences
            .placed
            .into_iter()
            .map(|(allocator, relation)| {
                let reference = relation.reference(binding.backend);
                (
                    allocator.to_owned(),
                    ResolvedSequence {
                        qualifier: relation.qualifier,
                        name: relation.name,
                        reference,
                    },
                )
            })
            .collect(),
    })
}

/// A model's logical allocators placed, and the issues of placing them, by
/// the position each group takes among resolution's issues.
struct SequenceIssues<'m> {
    placed: Vec<(&'m str, Relation)>,
    unknown: Vec<BindingIssue>,
    unplaced: Vec<BindingIssue>,
    collisions: Vec<BindingIssue>,
}

/// Places every logical allocator of `model`, judging each against the
/// tables `holders` already hold.
fn sequence_issues<'m>(
    binding: &Binding,
    model: &'m DomainModel,
    holders: &HashMap<(&[String], &str), &EntityIdentity>,
) -> SequenceIssues<'m> {
    let allocators: BTreeMap<&str, (&KeySequence, NeutralType)> = model
        .entities()
        .flat_map(|entity| entity.attributes().collect::<Vec<_>>())
        .filter_map(|attribute| {
            attribute
                .key_sequence()
                .map(|sequence| (sequence.name(), (sequence, attribute.neutral_type())))
        })
        .collect();
    let unknown_sequences = binding
        .sequences
        .keys()
        .filter(|allocator| !allocators.contains_key(allocator.as_str()))
        .map(|allocator| {
            BindingIssue::new("binding-sequence-unknown", path(&["sequences", allocator]))
        });
    let unrepresentable = allocators
        .iter()
        .filter(|(_, (sequence, key_type))| {
            let step = i128::from(sequence.batch_size()) * i128::from(sequence.increment_size());
            !binding
                .backend
                .holds_sequence(*key_type, step, sequence.initial_value())
        })
        .map(|(allocator, _)| {
            BindingIssue::new(
                "binding-sequence-unrepresentable",
                path(&["sequences", allocator]),
            )
        });
    let sequences: Vec<Result<(&str, Relation), Vec<BindingIssue>>> = allocators
        .keys()
        .map(|&allocator| place_sequence(binding, allocator).map(|sequence| (allocator, sequence)))
        .collect();
    let placed_sequences: Vec<&(&str, Relation)> = sequences
        .iter()
        .filter_map(|placed| placed.as_ref().ok())
        .collect();
    let mut sequence_holders: HashMap<&Relation, &str> = HashMap::new();
    let sequence_collisions: Vec<BindingIssue> = placed_sequences
        .iter()
        .filter_map(|(allocator, sequence)| {
            sequence_holders
                .insert(sequence, allocator)
                .map(|earlier| BindingIssue {
                    related: vec![path(&["sequences", earlier])],
                    ..BindingIssue::new(
                        "binding-sequence-collision",
                        path(&["sequences", allocator]),
                    )
                })
        })
        .collect();
    let sequence_table_collisions = placed_sequences.iter().filter_map(|(allocator, sequence)| {
        holders
            .get(&(sequence.qualifier.as_slice(), sequence.name.as_str()))
            .map(|owner| BindingIssue {
                related: vec![path(&["entities", &owner.to_string()])],
                ..BindingIssue::new(
                    "binding-sequence-table-collision",
                    path(&["sequences", allocator]),
                )
            })
    });
    let unplaced_sequences: Vec<BindingIssue> = sequences
        .iter()
        .filter_map(|placed| placed.as_ref().err())
        .flatten()
        .cloned()
        .chain(unrepresentable)
        .collect();
    let collisions = sequence_collisions
        .into_iter()
        .chain(sequence_table_collisions)
        .collect();
    SequenceIssues {
        unknown: unknown_sequences.collect(),
        unplaced: unplaced_sequences,
        collisions,
        placed: sequences.into_iter().flatten().collect(),
    }
}

/// Where an entry or a section of the binding supplies a location, and the
/// path of that position.
type Supplied<'b> = Option<(&'b Location, Vec<String>)>;

/// The location a section supplies at `section_path`.
fn supplied<'b>(
    location: Option<&'b Location>,
    section_path: Vec<String>,
    component: &str,
) -> Supplied<'b> {
    location.map(|location| (location, [section_path, path(&[component])].concat()))
}

/// The owner's physical table: its location from its entry, its namespace or
/// the default, and its name from its entry or its declared table.
fn place(binding: &Binding, owner: EntityMetadata<'_>) -> Result<ResolvedTable, Vec<BindingIssue>> {
    let identity = owner.identity();
    let entry_path = path(&["entities", &identity.to_string()]);
    let entry = binding.entities.get(identity);
    let component = binding.component;
    let location = supplied(
        entry.and_then(|entry| entry.location.as_ref()),
        entry_path.clone(),
        component,
    )
    .or_else(|| {
        identity
            .namespace()
            .and_then(|namespace| binding.namespaces.get_key_value(namespace))
            .and_then(|(namespace, location)| {
                supplied(Some(location), path(&["namespaces", namespace]), component)
            })
    })
    .or_else(|| supplied(binding.default.as_ref(), path(&["default"]), component));
    let name = entry.and_then(|entry| entry.table.clone()).map_or_else(
        || {
            (
                owner.table().unwrap_or_default().to_owned(),
                entry_path.clone(),
            )
        },
        |table| (table, [entry_path.clone(), path(&["table"])].concat()),
    );
    let relation = judged(
        &location,
        name,
        BindingIssue::new("binding-table-unresolved", entry_path),
    )?;
    let reference = relation.reference(binding.backend);
    Ok(ResolvedTable {
        qualifier: relation.qualifier,
        name: relation.name,
        reference,
    })
}

/// A relation's physical name: its qualifier and its local name.
#[derive(Debug, PartialEq, Eq, Hash)]
struct Relation {
    qualifier: Vec<String>,
    name: String,
}

impl Relation {
    /// The relation as SQL names it in `dialect`: each component quoted
    /// alone, joined by dots.
    fn reference(&self, dialect: &Dialect) -> String {
        self.qualifier
            .iter()
            .chain([&self.name])
            .map(|component| dialect.quote(component).into_owned())
            .collect::<Vec<_>>()
            .join(".")
    }
}

/// The allocator's physical sequence: its location from its entry or the
/// default, and its name from its entry or its allocator key. Sequences
/// follow no namespace.
fn place_sequence(binding: &Binding, allocator: &str) -> Result<Relation, Vec<BindingIssue>> {
    let entry_path = path(&["sequences", allocator]);
    let entry = binding.sequences.get(allocator);
    let component = binding.component;
    let location = supplied(
        entry.and_then(|entry| entry.location.as_ref()),
        entry_path.clone(),
        component,
    )
    .or_else(|| supplied(binding.default.as_ref(), path(&["default"]), component));
    let name = entry.and_then(|entry| entry.sequence.clone()).map_or_else(
        || (allocator.to_owned(), entry_path.clone()),
        |sequence| (sequence, [entry_path.clone(), path(&["sequence"])].concat()),
    );
    judged(
        &location,
        name,
        BindingIssue::new("binding-sequence-unresolved", entry_path),
    )
}

/// The relation a location and a name place, each judged apart so that each
/// reports its own issue, or `unresolved` where no location is supplied.
fn judged(
    location: &Supplied<'_>,
    (name, name_path): (String, Vec<String>),
    unresolved: BindingIssue,
) -> Result<Relation, Vec<BindingIssue>> {
    let location_issue = match location {
        None => Some(unresolved),
        Some((location, location_path)) => location
            .0
            .iter()
            .any(|component| invalid(component))
            .then(|| BindingIssue::new("binding-identifier-invalid", location_path.clone())),
    };
    let name_issue =
        invalid(&name).then(|| BindingIssue::new("binding-identifier-invalid", name_path));
    let issues: Vec<BindingIssue> = location_issue.into_iter().chain(name_issue).collect();
    match location {
        Some((location, _)) if issues.is_empty() => Ok(Relation {
            qualifier: location.0.clone(),
            name,
        }),
        _ => Err(issues),
    }
}

/// Whether a resolved identifier component is one the backend cannot keep
/// whole.
fn invalid(component: &str) -> bool {
    component.contains('\0') || component.len() > MAX_IDENTIFIER_BYTES
}
