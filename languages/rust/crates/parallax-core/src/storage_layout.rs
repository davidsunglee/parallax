//! Storage Layout's Rule Set: the physical column claims of each mapping
//! owner's table, and the consequences of a document layout.

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};

use crate::inheritance::{Families, TableGroup};
use crate::model::{
    AttributeId, AttributeMetadata, Candidate, CandidateDomainModel, EntityMetadata, Issue,
    IssueCode, ModelLocation, Multiplicity, StorageLayout, default_column,
};
use crate::relationship::Endpoints;

#[derive(Debug, Clone, Copy)]
pub(crate) enum StorageLayoutCode {
    ColumnCollision,
    DocumentMemberColumnOverride,
    IndexOverDocumentMember,
}

impl IssueCode for StorageLayoutCode {
    fn code(self) -> &'static str {
        match self {
            Self::ColumnCollision => "storage-layout-column-collision",
            Self::DocumentMemberColumnOverride => "storage-layout-document-member-column-override",
            Self::IndexOverDocumentMember => "storage-layout-index-over-document-member",
        }
    }
}

type StorageLayoutIssue = Issue<StorageLayoutCode>;
type Attribute<'m> = AttributeMetadata<'m>;
type Entity<'m> = EntityMetadata<'m, Candidate>;

/// Every column and layout defect of the candidate, mapping owner by mapping
/// owner. Two owners that declare one table name are no defect here: a
/// Database Binding decides whether they share a physical table.
pub(crate) fn validate(
    candidate: &CandidateDomainModel,
    families: &Families<'_>,
    endpoints: &Endpoints<'_>,
) -> Vec<StorageLayoutIssue> {
    let groups: Vec<Owner<'_, '_>> = families
        .table_groups(candidate)
        .into_iter()
        .map(|group| Owner::new(group, endpoints))
        .collect();
    let collisions = groups.iter().flat_map(Owner::collisions);
    // A table-per-concrete-subtype family reaches an ancestor's member once
    // per concrete table, under one root: the member is one resident.
    let mut seen = HashSet::new();
    let resident: Vec<(Attribute<'_>, Entity<'_>)> = groups
        .iter()
        .flat_map(|owner| {
            owner
                .resident()
                .map(move |attribute| (attribute, owner.group.root))
        })
        .filter(|(attribute, _)| seen.insert(attribute.id()))
        .collect();
    let overrides = resident
        .iter()
        .filter(|(attribute, _)| attribute.column() != default_column(attribute.name()))
        .map(|(attribute, root)| {
            Issue::new(
                StorageLayoutCode::DocumentMemberColumnOverride,
                attribute.location(),
                vec![root.location()],
                format!(
                    "the document-resident member {} declares the column {}, which it does not occupy",
                    attribute.name(),
                    attribute.column()
                ),
            )
        });
    collisions
        .chain(overrides)
        .chain(index_issues(candidate, &seen))
        .collect()
}

/// One mapping owner's group and, when its root lays rows out as a document,
/// the structured column that carries them.
struct Owner<'m, 'e> {
    group: TableGroup<'m>,
    document: Option<&'m str>,
    endpoints: &'e Endpoints<'m>,
}

impl<'m, 'e> Owner<'m, 'e> {
    fn new(group: TableGroup<'m>, endpoints: &'e Endpoints<'m>) -> Self {
        let document = match group.root.declared_layout() {
            Some(StorageLayout::Document { column }) => Some(column.as_ref()),
            Some(StorageLayout::Columns) | None => None,
        };
        Self {
            group,
            document,
            endpoints,
        }
    }

    fn attributes(&self) -> impl Iterator<Item = Attribute<'m>> + '_ {
        self.group
            .declarations
            .iter()
            .flat_map(EntityMetadata::declared_attributes)
    }

    /// Whether the attribute keeps a column of its own under a document
    /// layout: a key, a join end, an axis endpoint, or an explicit version.
    fn direct(&self, attribute: &Attribute<'m>) -> bool {
        attribute.is_primary_key()
            || attribute.optimistic_locking()
            || self.endpoints.joins(attribute)
            || self.group.root.declared_as_of_axes().any(|axis| {
                axis.start().id() == attribute.id() || axis.end().id() == attribute.id()
            })
    }

    /// The attributes the shared structured column carries.
    fn resident(&self) -> impl Iterator<Item = Attribute<'m>> + '_ {
        self.attributes()
            .filter(|attribute| self.document.is_some() && !self.direct(attribute))
    }

    /// The table's column claims in diagnostic order: keys, the tag, the
    /// remaining direct attributes, then the structured column. A
    /// framework-owned claim is located at the root's declaration.
    fn claims(&self) -> impl Iterator<Item = (&'m str, ModelLocation)> + '_ {
        let root = self.group.root.location();
        let (keys, rest): (Vec<Attribute<'m>>, Vec<Attribute<'m>>) = self
            .attributes()
            .filter(|attribute| self.document.is_none() || self.direct(attribute))
            .partition(Attribute::is_primary_key);
        let attribute = |attribute: Attribute<'m>| (attribute.column(), attribute.location());
        keys.into_iter()
            .map(attribute)
            .chain(self.group.tag_column.map(|tag| (tag, root.clone())))
            .chain(rest.into_iter().map(attribute))
            .chain(self.document.map(|column| (column, root.clone())))
    }

    /// Each claim of a column an earlier claim already holds, related to the
    /// first.
    fn collisions(&self) -> Vec<StorageLayoutIssue> {
        let mut claimed: HashMap<&str, ModelLocation> = HashMap::new();
        let table = self.group.table;
        self.claims()
            .filter_map(|(column, location)| match claimed.entry(column) {
                Entry::Vacant(vacant) => {
                    vacant.insert(location);
                    None
                }
                Entry::Occupied(occupied) => Some(Issue::new(
                    StorageLayoutCode::ColumnCollision,
                    location,
                    vec![occupied.get().clone()],
                    format!("the column {column} is already claimed in the table {table}"),
                )),
            })
            .collect()
    }
}

/// The index components that reach into a structured document: a resident
/// attribute, or a scalar collection, whose column holds an array.
fn index_issues(
    candidate: &CandidateDomainModel,
    resident: &HashSet<AttributeId>,
) -> Vec<StorageLayoutIssue> {
    candidate
        .entities()
        .flat_map(|entity| {
            entity.indices().flat_map(move |index| {
                let location =
                    ModelLocation::Index(entity.identity().clone(), index.name().to_owned().into());
                index
                    .attributes()
                    .filter(|component| {
                        component.multiplicity() == Multiplicity::Many
                            || resident.contains(&component.id())
                    })
                    .map(move |component| {
                        Issue::new(
                            StorageLayoutCode::IndexOverDocumentMember,
                            location.clone(),
                            vec![component.location()],
                            format!(
                                "the index names {}, which is stored as a structured document",
                                component.name()
                            ),
                        )
                    })
            })
        })
        .collect()
}
