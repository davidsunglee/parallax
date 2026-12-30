//! Database Binding: where one deployment places a model's tables and
//! sequences, and the offline resolution that places every mapping owner and
//! every logical allocator of a model, naming each temporal table's
//! constraints, or refuses.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::ops::RangeInclusive;

use sha2::{Digest, Sha256};

use crate::dialect::Dialect;
use crate::model::{
    DomainModel, EntityId, EntityIdentity, EntityMetadata, KeySequence, TemporalDimension,
};
use crate::storage_layout::{AxisColumns, ColumnPosition, Table, TemporalConstraints};
use crate::value::NeutralType;

mod breaking_changes;
mod document;

pub(crate) use breaking_changes::breaking_changes;
pub use breaking_changes::{
    AllocatorSettingsChanged, BreakingChange, SequenceRelocated, TableRelocated,
};
pub use document::BindingDocument;

/// A location's qualifier: the components that place a table or a sequence,
/// in the backend's order, each a raw identifier.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DatabaseLocation(Vec<String>);

impl DatabaseLocation {
    #[must_use]
    pub fn new(components: Vec<String>) -> Self {
        Self(components)
    }
}

/// One mapping owner's override: a location, a table name, or both.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TableOverride {
    location: Option<DatabaseLocation>,
    table: Option<String>,
}

impl TableOverride {
    #[must_use]
    pub fn new(location: Option<DatabaseLocation>, table: Option<String>) -> Self {
        Self { location, table }
    }
}

/// One logical allocator's override: a location, a sequence name, or both.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SequenceOverride {
    location: Option<DatabaseLocation>,
    sequence: Option<String>,
}

impl SequenceOverride {
    #[must_use]
    pub fn new(location: Option<DatabaseLocation>, sequence: Option<String>) -> Self {
        Self { location, sequence }
    }
}

/// A binding for one backend, normalized: each map in canonical order. Two
/// bindings are equal when their normalized contents are.
#[derive(Debug, Clone)]
pub struct DatabaseBinding {
    backend: &'static Dialect,
    /// The name of the location's one component in the binding document.
    component: &'static str,
    default: Option<DatabaseLocation>,
    namespaces: BTreeMap<String, DatabaseLocation>,
    entities: BTreeMap<EntityIdentity, TableOverride>,
    sequences: BTreeMap<String, SequenceOverride>,
    /// Whether the definition rules are known to hold: a document's walk
    /// judged them, and nothing has changed the binding since.
    defined: bool,
}

impl DatabaseBinding {
    /// The binding for `backend`, whose locations' component is named
    /// `component` in its document.
    #[must_use]
    pub fn new(
        backend: &'static Dialect,
        component: &'static str,
        default: Option<DatabaseLocation>,
        namespaces: impl IntoIterator<Item = (String, DatabaseLocation)>,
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
            defined: false,
        }
    }

    /// This binding with `location` as its default.
    #[must_use]
    pub fn with_default(self, location: DatabaseLocation) -> Self {
        Self {
            default: Some(location),
            defined: false,
            ..self
        }
    }

    /// This binding placing the exact Entity Namespace `namespace` at
    /// `location`, in place of any earlier location for it.
    #[must_use]
    pub fn with_namespace(mut self, namespace: String, location: DatabaseLocation) -> Self {
        self.namespaces.insert(namespace, location);
        Self {
            defined: false,
            ..self
        }
    }

    /// This binding overriding the mapping owner `entity` with `table`, in
    /// place of any earlier override of it.
    #[must_use]
    pub fn with_entity(mut self, entity: EntityIdentity, table: TableOverride) -> Self {
        self.entities.insert(entity, table);
        Self {
            defined: false,
            ..self
        }
    }

    /// This binding overriding the logical allocator keyed `allocator` with
    /// `sequence`, in place of any earlier override of it.
    #[must_use]
    pub fn with_sequence(mut self, allocator: String, sequence: SequenceOverride) -> Self {
        self.sequences.insert(allocator, sequence);
        Self {
            defined: false,
            ..self
        }
    }
}

impl PartialEq for DatabaseBinding {
    fn eq(&self, other: &Self) -> bool {
        self.backend == other.backend
            && self.component == other.component
            && self.default == other.default
            && self.namespaces == other.namespaces
            && self.entities == other.entities
            && self.sequences == other.sequences
    }
}

impl Eq for DatabaseBinding {}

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

/// One mapping owner's physical table: its qualifier, its local name, its
/// reference in SQL, each component quoted alone, and the names its temporal
/// constraints and its document root check take.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedTable {
    qualifier: Vec<String>,
    name: String,
    reference: String,
    temporal_constraint_names: Option<TemporalConstraintNames>,
    document_root_check: Option<String>,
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

    /// The names of the table's [`TemporalConstraints`], where its layout
    /// has them.
    #[must_use]
    pub fn temporal_constraint_names(&self) -> Option<&TemporalConstraintNames> {
        self.temporal_constraint_names.as_ref()
    }

    /// The name of the check holding the table's shared structured column
    /// to a JSON object, where its layout has a [`Table::document_root`].
    #[must_use]
    pub fn document_root_check(&self) -> Option<&str> {
        self.document_root_check.as_deref()
    }
}

/// The names a temporal table's history constraints and primary key take on
/// one physical table, each derived from its definition and the table's raw
/// local name, so a qualifier-only move keeps every name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemporalConstraintNames {
    primary_key: String,
    valid_check: Option<String>,
    transaction_check: String,
    exclusion: String,
}

impl TemporalConstraintNames {
    #[must_use]
    pub fn primary_key(&self) -> &str {
        &self.primary_key
    }

    /// The name of the interval check on the axis of `dimension`, where the
    /// table has that axis.
    #[must_use]
    pub fn interval_check(&self, dimension: TemporalDimension) -> Option<&str> {
        match dimension {
            TemporalDimension::ValidTime => self.valid_check.as_deref(),
            TemporalDimension::TransactionTime => Some(&self.transaction_check),
        }
    }

    #[must_use]
    pub fn exclusion(&self) -> &str {
        &self.exclusion
    }

    /// The names `constraints` and `layout`'s primary key take on the
    /// physical table whose raw local name is `table`.
    fn of(table: &str, layout: &Table, constraints: &TemporalConstraints) -> Self {
        let columns = |positions: &[ColumnPosition]| -> Vec<&str> {
            positions
                .iter()
                .map(|&position| layout.column(position).name())
                .collect()
        };
        let range = |axis: AxisColumns| columns(&[axis.start(), axis.end()]);
        let check = |axis: AxisColumns| {
            let kind = match axis.dimension() {
                TemporalDimension::ValidTime => "valid",
                TemporalDimension::TransactionTime => "tx",
            };
            constraint_name(table, kind, &[("lt", range(axis))])
        };
        let exclusion: Vec<(&str, Vec<&str>)> = [("eq", columns(constraints.logical_key()))]
            .into_iter()
            .chain(constraints.axes().map(|axis| ("overlap", range(axis))))
            .collect();
        Self {
            primary_key: constraint_name(table, "pk", &[("unique", columns(layout.primary_key()))]),
            valid_check: constraints.valid().map(check),
            transaction_check: check(constraints.transaction()),
            exclusion: constraint_name(table, "excl", &exclusion),
        }
    }
}

/// One logical allocator's physical sequence: its qualifier, its local
/// name, and its reference in SQL, each component quoted alone, with the
/// model's declaration of the allocator, the type of the keys it hands out
/// and its key range: the key type's values the backend's sequences hold.
/// Allocation and the comparison of two bindings read its allocation
/// settings from this one view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedSequence {
    qualifier: Vec<String>,
    name: String,
    reference: String,
    declared: KeySequence,
    key_type: NeutralType,
    key_range: RangeInclusive<i64>,
}

/// What a sequence's blocks depend on: its batch size, its increment size
/// and its key range. The initial value only places a new sequence and is
/// no part of them.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct AllocationSettings {
    batch_size: i64,
    increment_size: i64,
    key_range: (i64, i64),
}

impl ResolvedSequence {
    /// The model's declaration of the allocator placed here.
    #[must_use]
    pub fn declared(&self) -> &KeySequence {
        &self.declared
    }

    /// The type of the keys the allocator hands out.
    #[must_use]
    pub fn key_type(&self) -> NeutralType {
        self.key_type
    }

    /// The keys the allocator may hand out: the key type's values that the
    /// backend's sequences hold.
    #[must_use]
    pub fn key_range(&self) -> RangeInclusive<i64> {
        self.key_range.clone()
    }

    pub(crate) fn allocation_settings(&self) -> AllocationSettings {
        AllocationSettings {
            batch_size: self.declared.batch_size(),
            increment_size: self.declared.increment_size(),
            key_range: (*self.key_range.start(), *self.key_range.end()),
        }
    }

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

/// The bytes every constraint name fits, whatever the dialect.
const CONSTRAINT_NAME_BYTES: usize = 63;
const CONSTRAINT_FINGERPRINT_VERSION: &str = "pxc-1";
const EMPTY_TABLE_PREFIX: &str = "table";
const FINGERPRINT_BYTES: usize = 16;
const HEX_DIGITS: &[u8; 16] = b"0123456789abcdef";

/// `<head>_<readable prefix>_<fingerprint>` within `limit` bytes: the name
/// Parallax derives for a physical object it creates. The fingerprint is the
/// first 128 bits of SHA-256 over `fingerprinted`, each field behind its
/// byte length as four big-endian bytes, in lowercase hexadecimal. The
/// readable prefix is `readable_input`'s ASCII letters, lowercased, and
/// digits, each run of anything else one underscore, cut to what the head
/// and the fingerprint leave, trimmed of underscores at either end after the
/// cut, and `empty_prefix` where nothing remains.
pub fn derived_name<'f>(
    head: &str,
    readable_input: &str,
    empty_prefix: &str,
    limit: usize,
    fingerprinted: impl IntoIterator<Item = &'f str>,
) -> String {
    let fingerprint = fingerprint(fingerprinted);
    let prefix = readable(readable_input);
    let budget = limit.saturating_sub(head.len() + fingerprint.len() + 2);
    let kept = Some(prefix[..budget.min(prefix.len())].trim_matches('_'))
        .filter(|kept| !kept.is_empty())
        .unwrap_or(empty_prefix);
    format!("{head}_{kept}_{fingerprint}")
}

/// The readable input's ASCII letters and digits, lowercased, each run of
/// anything else one underscore, and none at either end.
fn readable(text: &str) -> String {
    text.split(|character: char| !character.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_ascii_lowercase)
        .collect::<Vec<_>>()
        .join("_")
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "a fingerprinted field is an identifier, far shorter than 4 GiB"
)]
fn fingerprint<'f>(fields: impl IntoIterator<Item = &'f str>) -> String {
    let digest = fields
        .into_iter()
        .fold(Sha256::new(), |digest, field| {
            digest
                .chain_update((field.len() as u32).to_be_bytes())
                .chain_update(field.as_bytes())
        })
        .finalize();
    digest
        .iter()
        .take(FINGERPRINT_BYTES)
        .flat_map(|byte| [byte >> 4, byte & 0x0f])
        .map(|nibble| char::from(HEX_DIGITS[usize::from(nibble)]))
        .collect()
}

/// The name `pxc_<kind>_…` of the constraint of `kind` on the physical table
/// whose raw local name is `table`, over its operand groups, each a
/// semantics and its columns.
fn constraint_name(table: &str, kind: &str, groups: &[(&str, Vec<&str>)]) -> String {
    let group_count = groups.len().to_string();
    let operand_counts: Vec<String> = groups
        .iter()
        .map(|(_, operands)| operands.len().to_string())
        .collect();
    let fields =
        [CONSTRAINT_FINGERPRINT_VERSION, table, kind, &group_count]
            .into_iter()
            .chain(groups.iter().zip(&operand_counts).flat_map(
                |((semantics, operands), count)| {
                    [*semantics, count.as_str()]
                        .into_iter()
                        .chain(operands.iter().copied())
                },
            ));
    derived_name(
        &format!("pxc_{kind}"),
        table,
        EMPTY_TABLE_PREFIX,
        CONSTRAINT_NAME_BYTES,
        fields,
    )
}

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

impl DatabaseBinding {
    /// Every place a location of this binding is written, with its path.
    fn locations(&self) -> impl Iterator<Item = (Vec<String>, &DatabaseLocation)> {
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
        let locations = self.locations().filter_map(|(path, location)| {
            location
                .0
                .iter()
                .find_map(|component| empty_identifier(component, path.clone()))
        });
        let tables = self.entities.iter().filter_map(|(identity, entry)| {
            entry.table.as_ref().and_then(|table| {
                empty_identifier(table, path(&["entities", &identity.to_string(), "table"]))
            })
        });
        let sequence_names = self.sequences.iter().filter_map(|(allocator, entry)| {
            entry.sequence.as_ref().and_then(|sequence| {
                empty_identifier(sequence, path(&["sequences", allocator, "sequence"]))
            })
        });
        let namespace_keys = self.namespaces.keys().filter_map(|key| namespace_key(key));
        let entity_keys = self.entities.keys().filter_map(entity_key);
        let sequence_keys = self.sequences.keys().filter_map(|key| sequence_key(key));
        refused(
            BindingPhase::Definition,
            locations
                .chain(tables)
                .chain(sequence_names)
                .chain(namespace_keys)
                .chain(entity_keys)
                .chain(sequence_keys)
                .collect(),
        )
    }
}

/// The issue of a physical identifier component that is empty, at `at`.
fn empty_identifier(component: &str, at: Vec<String>) -> Option<BindingIssue> {
    component
        .is_empty()
        .then(|| BindingIssue::new("binding-identifier-invalid", at))
}

/// The issue of a `namespaces` key that is not an Entity Namespace.
fn namespace_key(namespace: &str) -> Option<BindingIssue> {
    (!EntityIdentity::from_strings(Some(namespace.to_owned()), "E".to_owned()).is_canonical()).then(
        || {
            BindingIssue::new(
                "binding-namespace-key-invalid",
                path(&["namespaces", namespace]),
            )
        },
    )
}

/// The issue of an `entities` key that is not an exact canonical Entity
/// identity.
fn entity_key(identity: &EntityIdentity) -> Option<BindingIssue> {
    (!identity.is_canonical()).then(|| {
        BindingIssue::new(
            "binding-entity-key-invalid",
            path(&["entities", &identity.to_string()]),
        )
    })
}

/// The issue of a `sequences` key that is not a nonempty allocator key.
fn sequence_key(allocator: &str) -> Option<BindingIssue> {
    allocator.is_empty().then(|| {
        BindingIssue::new(
            "binding-sequence-key-invalid",
            path(&["sequences", allocator]),
        )
    })
}

/// Places every mapping owner and every logical allocator of `model` as
/// `binding` says.
///
/// # Errors
///
/// [`BindingRefusal`] holds every issue of the binding's own shape, or else
/// every issue of placing the model.
pub fn resolve(
    binding: &DatabaseBinding,
    model: &DomainModel,
) -> Result<ResolvedBinding, BindingRefusal> {
    if !binding.defined {
        binding.definition()?;
    }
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
            .map(|(declared, key_type, relation)| {
                let reference = relation.reference(binding.backend);
                (
                    declared.name().to_owned(),
                    ResolvedSequence {
                        qualifier: relation.qualifier,
                        name: relation.name,
                        reference,
                        declared: declared.clone(),
                        key_type,
                        key_range: binding.backend.key_range(key_type),
                    },
                )
            })
            .collect(),
    })
}

/// A model's logical allocators placed, and the issues of placing them, by
/// the position each group takes among resolution's issues.
struct SequenceIssues<'m> {
    placed: Vec<(&'m KeySequence, NeutralType, Relation)>,
    unknown: Vec<BindingIssue>,
    unplaced: Vec<BindingIssue>,
    collisions: Vec<BindingIssue>,
}

/// Places every logical allocator of `model`, judging each against the
/// tables `holders` already hold.
fn sequence_issues<'m>(
    binding: &DatabaseBinding,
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
            !binding
                .backend
                .holds_sequence(*key_type, sequence.step(), sequence.initial_value())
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
        placed: sequences
            .into_iter()
            .flatten()
            .map(|(allocator, relation)| {
                let (declared, key_type) = allocators[allocator];
                (declared, key_type, relation)
            })
            .collect(),
    }
}

/// Where an entry or a section of the binding supplies a location, and the
/// path of that position.
type Supplied<'b> = Option<(&'b DatabaseLocation, Vec<String>)>;

/// The location a section supplies at `section_path`.
fn supplied<'b>(
    location: Option<&'b DatabaseLocation>,
    section_path: Vec<String>,
    component: &str,
) -> Supplied<'b> {
    location.map(|location| (location, [section_path, path(&[component])].concat()))
}

/// The owner's physical table: its location from its entry, its namespace or
/// the default, and its name from its entry or its declared table.
fn place(
    binding: &DatabaseBinding,
    owner: EntityMetadata<'_>,
) -> Result<ResolvedTable, Vec<BindingIssue>> {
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
        binding.backend,
        &location,
        name,
        BindingIssue::new("binding-table-unresolved", entry_path),
    )?;
    let reference = relation.reference(binding.backend);
    let layout = owner.owned_table();
    let temporal_constraint_names = layout.and_then(|layout| {
        layout
            .temporal_constraints()
            .map(|constraints| TemporalConstraintNames::of(&relation.name, layout, constraints))
    });
    let document_root_check = layout.and_then(|layout| {
        layout.document_root().map(|root| {
            let column = layout.column(root).name();
            constraint_name(&relation.name, "doc", &[("object", vec![column])])
        })
    });
    Ok(ResolvedTable {
        qualifier: relation.qualifier,
        name: relation.name,
        reference,
        temporal_constraint_names,
        document_root_check,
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
fn place_sequence(
    binding: &DatabaseBinding,
    allocator: &str,
) -> Result<Relation, Vec<BindingIssue>> {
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
        binding.backend,
        &location,
        name,
        BindingIssue::new("binding-sequence-unresolved", entry_path),
    )
}

/// The relation a location and a name place, each judged apart so that each
/// reports its own issue, or `unresolved` where no location is supplied.
fn judged(
    dialect: &Dialect,
    location: &Supplied<'_>,
    (name, name_path): (String, Vec<String>),
    unresolved: BindingIssue,
) -> Result<Relation, Vec<BindingIssue>> {
    let location_issue = match location {
        None => Some(unresolved),
        Some((location, location_path)) => location
            .0
            .iter()
            .any(|component| !dialect.keeps_whole(component))
            .then(|| BindingIssue::new("binding-identifier-invalid", location_path.clone())),
    };
    let name_issue = (!dialect.keeps_whole(&name))
        .then(|| BindingIssue::new("binding-identifier-invalid", name_path));
    let issues: Vec<BindingIssue> = location_issue.into_iter().chain(name_issue).collect();
    match location {
        Some((location, _)) if issues.is_empty() => Ok(Relation {
            qualifier: location.0.clone(),
            name,
        }),
        _ => Err(issues),
    }
}
