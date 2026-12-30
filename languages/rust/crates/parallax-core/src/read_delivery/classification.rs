//! Root classification: what stored data that contradicts the model was
//! found to be, and what each root a read fetched to deliver comes to, the
//! roots before the first that fails each kept or classified in result
//! order.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::document_codec::{Finding, FindingKind, StoredValuePathStep, place};
use crate::error::{Error, ErrorKind};
use crate::model::{DomainModel, EntityIdentity, EntityMetadata, FieldPosition};
use crate::port::CellError;
use crate::provenance::ModelEdition;
use crate::sql::StatementTemplate;
use crate::temporal_read::TemporalPin;
use crate::value::Value;
use crate::version::Version;

use super::grouping::{FetchedRowConflict, RowLocation, differing};
use super::rows::cell_refusal;
use super::{FetchedGraph, ObjectLocation, StoredDataIssue, ordinal, read_index};

/// What a read's roots come to: each root its stored data classifies, in
/// result order, and the failure of the first root that fails otherwise,
/// by reaching unequal observations of one logical row or an object that
/// failed to decode for another reason, with only the roots before it
/// classified.
#[derive(Debug)]
pub struct RootOutcomes {
    pub classified: Box<[ClassifiedRoot]>,
    pub failure: Option<Error>,
}

/// A root a read fetched to deliver whose stored data contradicts the
/// model, which no object stands for: its index among the roots so fetched,
/// and the invalid root that takes its place. A delivery that ends at an
/// earlier root never reaches it.
#[derive(Debug, Clone)]
pub struct ClassifiedRoot {
    pub index: u32,
    pub root: InvalidRoot,
}

/// A fetched row whose family tag names no concrete the read selects: its
/// index in its fetch's result set, and the tag's issue.
pub(super) struct UnresolvedFamilyRow {
    pub(super) row: u32,
    pub(super) issue: StoredDataIssue,
}

/// A root of a checked read whose stored data contradicts the model, in
/// place of the node it could not be: what its stored data was found to be,
/// where it stands in its delivery, each locator its own row decoded, and
/// the edition its read was served under.
/// It publishes none of the root's data and grants no write. It converts
/// into the [`ErrorKind::InvalidData`] error the read fails with unchecked,
/// coded as its first issue is, which
/// [`Error::as_invalid_root`] gives back.
#[derive(Clone)]
pub struct InvalidRoot(Arc<Located>);

struct Located {
    issues: Box<[StoredDataIssue]>,
    ordinal: u64,
    object_key: Option<ObjectKey>,
    revision: Option<Revision>,
    edition: ModelEdition,
}

/// Which revision of its object a root's row holds: an explicitly
/// versioned object's version, or a temporal object's milestone.
#[derive(Debug, Clone, Copy)]
pub(super) enum Revision {
    Version(Version),
    Milestone(TemporalPin),
}

impl InvalidRoot {
    /// The invalid root of the root at `ordinal` in its delivery, whose row
    /// decoded `object_key` and `revision`, read under `edition`.
    pub(super) fn new(
        issues: Vec<StoredDataIssue>,
        ordinal: u64,
        (object_key, revision): (Option<ObjectKey>, Option<Revision>),
        edition: ModelEdition,
    ) -> Self {
        Self(Arc::new(Located {
            issues: issues.into(),
            ordinal,
            object_key,
            revision,
            edition,
        }))
    }

    /// What the root's stored data was found to be: each issue of an
    /// object it reaches, its own or an included one's.
    #[must_use]
    pub fn issues(&self) -> &[StoredDataIssue] {
        &self.0.issues
    }

    /// The root's position among every root its delivery handed out,
    /// counted from zero: in a whole result or one requested page, among
    /// that result's or page's roots, and in a stream, across all of its
    /// pages. It tells roots of one delivery apart and selects nothing in
    /// another read.
    #[must_use]
    pub fn ordinal(&self) -> u64 {
        self.0.ordinal
    }

    /// The root's own object: none where its row's family tag or primary
    /// key is what its stored data contradicts. An issue of an included
    /// object leaves it.
    #[must_use]
    pub fn object_key(&self) -> Option<&ObjectKey> {
        self.0.object_key.as_ref()
    }

    /// The version the root's row holds, of an explicitly versioned entity;
    /// none where its version is not one.
    #[must_use]
    pub fn version(&self) -> Option<Version> {
        match self.0.revision {
            Some(Revision::Version(version)) => Some(version),
            _ => None,
        }
    }

    /// The milestone the root's row holds, as the pin of its own start on
    /// each dimension its entity declares: where the root's milestone
    /// stands, whatever instant the read stood at, which
    /// `Node::temporal_pin()` reports instead. None for an entity with no
    /// As-Of Axis and where a start is no instant; an end alone leaves it.
    #[must_use]
    pub fn milestone_pin(&self) -> Option<TemporalPin> {
        match self.0.revision {
            Some(Revision::Milestone(pin)) => Some(pin),
            _ => None,
        }
    }
}

/// Prints the root's issues, which spell no stored value.
impl std::fmt::Display for InvalidRoot {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let issues: Vec<String> = self.issues().iter().map(ToString::to_string).collect();
        formatter.write_str(&issues.join("; "))
    }
}

impl std::fmt::Debug for InvalidRoot {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("InvalidRoot")
            .field("ordinal", &self.0.ordinal)
            .field("object_key", &self.0.object_key)
            .field("revision", &self.0.revision)
            .field("issues", &self.0.issues)
            .field("edition", &self.0.edition)
            .finish()
    }
}

impl std::error::Error for InvalidRoot {}

impl From<InvalidRoot> for Error {
    fn from(invalid: InvalidRoot) -> Self {
        let edition = invalid.0.edition.clone();
        Self::new(
            ErrorKind::InvalidData,
            invalid.issues()[0].code(),
            invalid.to_string(),
        )
        .with_edition(&edition)
        .with_invalid_root(invalid)
    }
}

/// An object's identity: its concrete entity and its primary-key values, in
/// key order.
#[derive(Debug, Clone, PartialEq)]
pub struct ObjectKey {
    entity: EntityIdentity,
    values: Arc<[Value]>,
}

impl ObjectKey {
    pub(super) fn new(entity: EntityIdentity, values: Arc<[Value]>) -> Self {
        Self { entity, values }
    }

    /// The object's concrete entity.
    #[must_use]
    pub fn entity(&self) -> &EntityIdentity {
        &self.entity
    }

    /// The key's values, in key order.
    #[must_use]
    pub fn values(&self) -> &[Value] {
        &self.values
    }
}

/// Each of core's stored-data issue codes a Rust read reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StoredDataIssueCode {
    AttributeNull,
    RequiredMemberAbsent,
    RequiredMemberNull,
    OneWrongKind,
    ManyWrongKind,
    LeafUndecodable,
    FamilyTagUnknown,
    PrimaryKeyNull,
    PrimaryKeyUndecodable,
}

impl StoredDataIssueCode {
    /// The code a document finding of `kind` is published as.
    fn found_in_document(kind: FindingKind) -> Self {
        match kind {
            FindingKind::RequiredMemberAbsent => Self::RequiredMemberAbsent,
            FindingKind::RequiredMemberNull => Self::RequiredMemberNull,
            FindingKind::OneWrongKind => Self::OneWrongKind,
            FindingKind::ManyWrongKind => Self::ManyWrongKind,
            FindingKind::LeafUndecodable => Self::LeafUndecodable,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::AttributeNull => "stored-data-attribute-null",
            Self::RequiredMemberAbsent => "stored-data-required-member-absent",
            Self::RequiredMemberNull => "stored-data-required-member-null",
            Self::OneWrongKind => "stored-data-one-wrong-kind",
            Self::ManyWrongKind => "stored-data-many-wrong-kind",
            Self::LeafUndecodable => "stored-data-leaf-undecodable",
            Self::FamilyTagUnknown => "stored-data-family-tag-unknown",
            Self::PrimaryKeyNull => "stored-data-primary-key-null",
            Self::PrimaryKeyUndecodable => "stored-data-primary-key-undecodable",
        }
    }

    /// What the stored row was found to hold, spelling no stored value.
    fn found(self) -> &'static str {
        match self {
            Self::AttributeNull | Self::RequiredMemberNull => {
                "holds a null, which it does not admit"
            }
            Self::RequiredMemberAbsent => "holds no value, which it requires",
            Self::OneWrongKind => "holds something other than one value object",
            Self::ManyWrongKind => "holds something other than a list of value objects",
            Self::LeafUndecodable => "holds a value outside its declared type",
            Self::FamilyTagUnknown => "holds a tag that names no concrete subtype the read selects",
            Self::PrimaryKeyNull => "holds a null, which a primary key does not admit",
            Self::PrimaryKeyUndecodable => "holds a primary key outside its declared type",
        }
    }
}

impl StoredDataIssue {
    /// The issue of a row of `template`'s statement whose tag, `tag`, names
    /// no concrete the read selects, reported at its family's root; none
    /// where the provider could not read the tag.
    pub(super) fn family_tag_unknown(
        model: &DomainModel,
        template: &StatementTemplate,
        tag: Option<Value>,
    ) -> Self {
        let family = model
            .entity_by_id(template.concretes()[0].entity)
            .family_root();
        Self {
            code: StoredDataIssueCode::FamilyTagUnknown,
            entity: family.identity().clone(),
            field: None,
            path: Arc::new([]),
            key: None,
            rejected: tag.map(Rejected::Scalar),
        }
    }

    /// The issue of `field` in a row of `entity` whose key values are
    /// `key`, whose stored value `invalid` says the field does not admit.
    pub(super) fn invalid_cell(
        entity: EntityMetadata<'_>,
        field: FieldPosition,
        key: Option<Arc<[Value]>>,
        invalid: &InvalidCell,
    ) -> Self {
        let attribute = entity.field(field);
        let code = match (invalid, attribute.is_primary_key()) {
            (InvalidCell::Null, false) => StoredDataIssueCode::AttributeNull,
            (InvalidCell::Null, true) => StoredDataIssueCode::PrimaryKeyNull,
            (_, false) => StoredDataIssueCode::LeafUndecodable,
            (_, true) => StoredDataIssueCode::PrimaryKeyUndecodable,
        };
        Self {
            code,
            entity: entity.identity().clone(),
            field: Some(Arc::from(attribute.name())),
            path: Arc::new([]),
            key,
            rejected: invalid.rejected().map(Rejected::Scalar),
        }
    }

    /// The issue `finding` reports of the stored value of `field`, a value
    /// object or a scalar collection, in a row of `entity` whose key values
    /// are `key`: placed at the field's name followed by the finding's
    /// path, about the declared field that path names.
    pub(super) fn document(
        entity: EntityMetadata<'_>,
        field: FieldPosition,
        key: Option<Arc<[Value]>>,
        finding: Finding,
    ) -> Self {
        let code = StoredDataIssueCode::found_in_document(finding.kind);
        let rejected = Rejected::found(finding.rejected);
        let path: Arc<[StoredValuePathStep]> = std::iter::once(StoredValuePathStep::Field(
            entity.field_at(field).name().into(),
        ))
        .chain(finding.path)
        .collect();
        let field = path
            .iter()
            .filter_map(StoredValuePathStep::field)
            .collect::<Vec<_>>()
            .join(".");
        Self {
            code,
            entity: entity.identity().clone(),
            field: Some(field.into()),
            path,
            key,
            rejected: Some(rejected),
        }
    }

    /// The issue `finding` reports of the stored value of the scalar
    /// `field`, which the shared document of a row of `entity` whose key
    /// values are `key` holds: what its own column would report, a missing
    /// or null value as the field's null, placed by the field alone, with
    /// the stored value the finding rejected.
    pub(super) fn resident_scalar(
        entity: EntityMetadata<'_>,
        field: FieldPosition,
        key: Option<Arc<[Value]>>,
        finding: Finding,
    ) -> Self {
        let code = match finding.kind {
            FindingKind::RequiredMemberAbsent | FindingKind::RequiredMemberNull => {
                StoredDataIssueCode::AttributeNull
            }
            kind => StoredDataIssueCode::found_in_document(kind),
        };
        Self {
            code,
            entity: entity.identity().clone(),
            field: Some(entity.field_at(field).name().into()),
            path: Arc::new([]),
            key,
            rejected: Some(Rejected::found(finding.rejected)),
        }
    }

    /// The issue of a document `field` of a row of `entity` whose key
    /// values are `key`, whose cell the provider could not read as JSON.
    pub(super) fn unreadable_document(
        entity: EntityMetadata<'_>,
        field: FieldPosition,
        key: Option<Arc<[Value]>>,
    ) -> Self {
        let name = entity.field_at(field).name();
        Self {
            code: StoredDataIssueCode::LeafUndecodable,
            entity: entity.identity().clone(),
            field: Some(name.into()),
            path: Arc::new([StoredValuePathStep::Field(name.into())]),
            key,
            rejected: None,
        }
    }

    /// The issue's code, one of core's stored-data issue codes.
    #[must_use]
    pub fn code(&self) -> &'static str {
        self.code.as_str()
    }

    /// The entity the issue is reported at: the affected object's concrete,
    /// or for a family tag its family's root.
    #[must_use]
    pub fn entity(&self) -> &EntityIdentity {
        &self.entity
    }

    /// The declared field whose stored value the issue is about, a value
    /// object's field by the names from the entity down, dot-separated:
    /// `address.phones.number`. None for a family tag.
    #[must_use]
    pub fn field(&self) -> Option<&str> {
        self.field.as_deref()
    }

    /// Where the stored value the issue is about sits in its row: each
    /// field's name and each collection element's position from the entity
    /// down. Empty where [`field`](Self::field) places it already: a
    /// single-valued field of the entity's own, or a family tag.
    #[must_use]
    pub fn path(&self) -> &[StoredValuePathStep] {
        &self.path
    }

    /// The key values of the object the issue is about, in key order: an
    /// included object where a relationship reached it from the root. None
    /// for a family tag, or where the object's key is what the issue is
    /// about.
    #[must_use]
    pub fn key(&self) -> Option<&[Value]> {
        self.key.as_deref()
    }

    /// The stored value the issue rejected, which is diagnosis only; none
    /// where the provider could not read the cell as its declared type.
    #[must_use]
    pub fn rejected_value(&self) -> Option<RejectedValue<'_>> {
        self.rejected.as_ref().map(|rejected| match rejected {
            Rejected::Scalar(value) => RejectedValue::Scalar(value),
            Rejected::Json(text) => RejectedValue::Json(text),
            Rejected::Missing => RejectedValue::MissingField,
        })
    }

    /// The [`ErrorKind::InvalidData`] error a read refusing the issue's
    /// object fails with, coded as the issue is.
    pub(super) fn refusal(&self) -> Error {
        Error::new(ErrorKind::InvalidData, self.code(), self.to_string())
    }
}

/// The stored value an issue rejected: a scalar, a JSON null as
/// [`Value::Null`] among them, a document's JSON text, or a field a stored
/// value object holds no key for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RejectedValue<'i> {
    Scalar(&'i Value),
    Json(&'i str),
    MissingField,
}

#[derive(Clone, PartialEq)]
pub(super) enum Rejected {
    Scalar(Value),
    Json(Box<str>),
    Missing,
}

impl Rejected {
    /// The evidence of the stored value a document finding rejected.
    fn found(rejected: crate::document_codec::Rejected) -> Self {
        match rejected {
            crate::document_codec::Rejected::Json(text) => Self::Json(text),
            crate::document_codec::Rejected::Null => Self::Scalar(Value::Null),
            crate::document_codec::Rejected::Missing => Self::Missing,
        }
    }
}

/// What the issue found, spelling no stored value.
impl std::fmt::Display for StoredDataIssue {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let found = self.code.found();
        let field = self
            .field
            .as_deref()
            .map(|field| match self.path.split_first() {
                Some((StoredValuePathStep::Field(name), below)) => place(name, below),
                _ => field.to_owned(),
            });
        match (&field, &self.key) {
            (None, _) => write!(formatter, "a row of the {} family {found}", self.entity),
            (Some(field), Some(key)) => write!(
                formatter,
                "{} {:?}: the field {field} {found}",
                self.entity, key
            ),
            (Some(field), None) => write!(
                formatter,
                "a row of {}: the field {field} {found}",
                self.entity
            ),
        }
    }
}

impl std::fmt::Debug for StoredDataIssue {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("StoredDataIssue")
            .field("code", &self.code.as_str())
            .field("entity", &self.entity)
            .field("field", &self.field)
            .field("path", &self.path)
            .field("key", &self.key)
            .finish_non_exhaustive()
    }
}

/// Why a stored cell is no value of the field reading it: a null where
/// the field is not nullable, a float that is not finite, or a cell the
/// provider could not read as the field's declared type.
pub(super) enum InvalidCell {
    Null,
    NotFinite(Value),
    Unreadable(CellError),
}

impl InvalidCell {
    /// The stored value the cell was found to hold, where one was read.
    fn rejected(&self) -> Option<Value> {
        match self {
            Self::Null => Some(Value::Null),
            Self::NotFinite(value) => Some(value.clone()),
            Self::Unreadable(_) => None,
        }
    }
}

impl FetchedGraph {
    /// The first root that reaches unequal observations of one logical row,
    /// and the refusal of its first such row. Unequal observations that
    /// only separate roots reach stand, each in its own root's graph.
    pub(super) fn conflicting_root(
        &self,
        conflicts: &[FetchedRowConflict],
    ) -> Result<Option<(u32, Error)>, Error> {
        if conflicts.is_empty() {
            return Ok(None);
        }
        let grouped: HashMap<ObjectLocation, usize> = conflicts
            .iter()
            .enumerate()
            .flat_map(|(index, conflict)| {
                conflict
                    .objects
                    .iter()
                    .map(move |&location| (location, index))
            })
            .collect();
        for root in 0..self.position_entries[0].len() {
            let mut reached: Vec<Vec<ObjectLocation>> =
                conflicts.iter().map(|_| Vec::new()).collect();
            self.reached(root, |location| {
                if let Some(&index) = grouped.get(&location) {
                    reached[index].push(location);
                }
            });
            let conflicting = reached
                .into_iter()
                .enumerate()
                .find_map(|(index, mut objects)| {
                    objects.sort_unstable_by_key(|object| ordinal(*object));
                    objects.dedup();
                    (objects.len() > 1).then_some((index, objects))
                });
            if let Some((index, objects)) = conflicting {
                return Ok(Some((root, self.conflict(&conflicts[index], &objects)?)));
            }
        }
        Ok(None)
    }

    /// The outcomes [`resolve_roots`](Self::resolve_roots) answers.
    pub(super) fn root_outcomes(
        &mut self,
        undecoded: Vec<(ObjectLocation, Error)>,
    ) -> RootOutcomes {
        let fetched = std::mem::take(&mut self.classified_roots);
        let tagged = std::mem::take(&mut self.tagged_entries);
        let conflict = self.first_conflict.take();
        if undecoded.is_empty() && tagged.is_empty() && conflict.is_none() {
            return RootOutcomes {
                classified: fetched,
                failure: None,
            };
        }
        let undecoded: HashMap<ObjectLocation, Result<Vec<StoredDataIssue>, Error>> = undecoded
            .into_iter()
            .map(|(location, error)| {
                let issues = self.object_row(location).stored_data_issues();
                (
                    location,
                    Some(issues)
                        .filter(|issues| !issues.is_empty())
                        .ok_or(error),
                )
            })
            .collect();
        let roots = self.position_entries[0].len();
        let examined = conflict.as_ref().map_or(roots, |(root, _)| *root);
        let mut tagged = tagged.into_iter().peekable();
        let mut kept = Vec::new();
        let mut classified = Vec::new();
        let mut failure = None;
        for root in 0..examined {
            let mut issues = tagged
                .next_if(|(entry, _)| *entry == root)
                .map_or_default(|(_, issues)| issues);
            let mut failed = None;
            if !undecoded.is_empty() {
                let mut seen = HashSet::new();
                self.reached(root, |location| match undecoded.get(&location) {
                    Some(Ok(found)) if seen.insert(location) => {
                        issues.extend(found.iter().cloned());
                    }
                    Some(Err(error)) if failed.is_none() => failed = Some(error),
                    _ => {}
                });
            }
            match (issues.is_empty(), failed) {
                (false, _) => classified.push((root, issues)),
                (true, Some(error)) => {
                    failure = Some((root, error.clone()));
                    break;
                }
                (true, None) => kept.push(root),
            }
        }
        let failure = failure.or(conflict);
        let indices: Vec<u32> = entry_indices(&fetched).take(roots as usize).collect();
        let classified: Vec<ClassifiedRoot> = classified
            .into_iter()
            .map(|(root, issues)| {
                let index = indices[root as usize];
                let row = self.object_row(self.position_entries[0].location(root));
                ClassifiedRoot {
                    index,
                    root: InvalidRoot::new(
                        issues,
                        self.preceding.saturating_add(u64::from(index)),
                        (row.object_key(), row.revision()),
                        self.edition.clone(),
                    ),
                }
            })
            .collect();
        if read_index(kept.len()) < roots {
            self.position_entries[0] = self.position_entries[0].picked(&kept);
        }
        let failing = failure
            .as_ref()
            .map_or(u32::MAX, |(root, _)| indices[*root as usize]);
        let mut classified: Vec<ClassifiedRoot> = fetched
            .into_vec()
            .into_iter()
            .filter(|root| root.index < failing)
            .chain(classified)
            .collect();
        classified.sort_unstable_by_key(|root| root.index);
        RootOutcomes {
            classified: classified.into(),
            failure: failure.map(|(_, error)| error),
        }
    }

    /// The refusal of a logical row whose unequal observations are decoded
    /// to the objects `objects`, naming its family and key, what the two of
    /// them first in stored-value order disagree on and where each was
    /// fetched, and none of their values. Which two it names is independent
    /// of the order rows arrive in and of the order Include Paths are
    /// stated in.
    fn conflict(
        &self,
        conflict: &FetchedRowConflict,
        objects: &[ObjectLocation],
    ) -> Result<Error, Error> {
        let mut ordered = Vec::with_capacity(objects.len());
        for location in objects {
            let concrete_rows = &self.concrete_rows[location.arena as usize];
            let entity = self.model.entity_by_id(concrete_rows.entity);
            let fetched = concrete_rows.at(location.object);
            let rows = &self.fetched_rows[fetched.fetch as usize];
            let stored = rows
                .stored_values(&self.model, fetched.row as usize)
                .map_err(cell_refusal)?;
            ordered.push((
                format!("{} {stored:?}", entity.identity()),
                fetched.fetch,
                fetched.row,
            ));
        }
        ordered.sort_unstable();
        let [left, right] = [&ordered[0], &ordered[1]].map(|(_, fetch, row)| RowLocation {
            fetch: *fetch,
            row: *row,
        });
        let fields = differing(&self.model, &self.fetched_rows, left, right)?.join(", ");
        let family = self
            .model
            .entity_by_id(self.concrete_rows[objects[0].arena as usize].entity)
            .family_root();
        let mut fetched = [(left.fetch, left.row), (right.fetch, right.row)];
        fetched.sort_unstable();
        let [(left_fetch, left_row), (right_fetch, right_row)] = fetched;
        Ok(Error::new(
            ErrorKind::InvalidData,
            "snapshot-fetched-row-conflict",
            format!(
                "{} {}: the rows fetched at ({}, {}) and ({}, {}), each a fetch and its row's \
                 ordinal there, hold unequal stored values for {fields}",
                family.identity(),
                conflict.key,
                left_fetch,
                left_row,
                right_fetch,
                right_row,
            ),
        ))
    }
}

/// The index of each entry of a root position among the roots a read
/// fetched to deliver, in entry order: each index that `classified`, the
/// roots its fetches classified in result order, does not hold.
fn entry_indices(classified: &[ClassifiedRoot]) -> impl Iterator<Item = u32> + '_ {
    let mut skipped = classified.iter().map(|root| root.index).peekable();
    (0..u32::MAX).filter(move |index| skipped.next_if_eq(index).is_none())
}
