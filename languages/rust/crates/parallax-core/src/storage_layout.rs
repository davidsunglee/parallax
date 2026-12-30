//! Storage Layout: the physical column claims of each mapping owner's table,
//! judged by the Rule Set and compiled into the facet's tables and entity
//! mappings once they hold.

mod facet;

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};

use crate::inheritance::{Families, TableGroup};
use crate::model::{
    AttributeId, AttributeMetadata, Candidate, CandidateDomainModel, EntityMetadata, Issue,
    ModelElement, Multiplicity, StorageLayout, ValueObjectMetadata, issue_codes,
};
use crate::relationship::Endpoints;

pub use facet::{
    AxisColumns, Column, ColumnPosition, ColumnTier, ColumnType, EntityMapping, FieldPlacement,
    Table, TemporalConstraints,
};
pub(crate) use facet::{ConcreteSelectionMapping, MappedConcrete, StorageLayoutFacet, compile};

issue_codes! {
    pub(crate) enum StorageLayoutCode {
        ColumnCollision => "storage-layout-column-collision",
        DocumentMemberColumnOverride => "storage-layout-document-member-column-override",
        IndexOverDocumentMember => "storage-layout-index-over-document-member",
    }
}

type StorageLayoutIssue = Issue<StorageLayoutCode>;
type Attribute<'m> = AttributeMetadata<'m>;
type ValueObject<'m> = ValueObjectMetadata<'m>;
type Entity<'m> = EntityMetadata<'m, Candidate>;

/// Every column and layout defect of the candidate, mapping owner by mapping
/// owner. Two owners that declare one table name are no defect here: a
/// Database Binding decides whether they share a physical table.
pub(crate) fn validate<'m>(
    candidate: &'m CandidateDomainModel,
    families: &Families<'m>,
    endpoints: &Endpoints<'m>,
) -> Vec<StorageLayoutIssue> {
    let groups = owners(candidate, families, endpoints);
    let collisions = groups.iter().flat_map(Owner::collisions);
    // A table-per-concrete-subtype family reaches an ancestor's field once
    // per concrete table, under one root: the field is one resident.
    let mut seen = HashSet::new();
    let resident: Vec<(Attribute<'_>, Entity<'_>)> = groups
        .iter()
        .flat_map(|owner| {
            owner
                .resident
                .iter()
                .map(move |&attribute| (attribute, owner.group.root))
        })
        .filter(|(attribute, _)| seen.insert(attribute.id()))
        .collect();
    let mut seen_documents = HashSet::new();
    let resident_documents = groups
        .iter()
        .filter(|owner| owner.document.is_some())
        .flat_map(|owner| {
            owner
                .value_objects
                .iter()
                .map(move |&value_object| (value_object, owner.group.root))
        })
        .filter(|(value_object, _)| seen_documents.insert(value_object.id()));
    let overrides = resident
        .iter()
        .filter_map(|(attribute, root)| {
            attribute
                .column_override()
                .map(|column| override_issue(attribute.element(), attribute.name(), column, *root))
        })
        .chain(resident_documents.filter_map(|(value_object, root)| {
            value_object.column_override().map(|column| {
                override_issue(value_object.element(), value_object.name(), column, root)
            })
        }));
    collisions
        .chain(overrides)
        .chain(index_issues(candidate, &seen))
        .collect()
}

fn override_issue(
    element: ModelElement,
    name: &str,
    column: &str,
    root: Entity<'_>,
) -> StorageLayoutIssue {
    Issue::new(
        StorageLayoutCode::DocumentMemberColumnOverride,
        element,
        vec![root.element()],
        format!(
            "the document-resident field {name} declares the column {column}, which it does not occupy"
        ),
    )
}

/// Every mapping owner's group, analysed once for the Rule Set and the facet.
fn owners<'m>(
    candidate: &'m CandidateDomainModel,
    families: &Families<'m>,
    endpoints: &Endpoints<'m>,
) -> Vec<Owner<'m>> {
    families
        .table_groups(candidate)
        .into_iter()
        .map(|group| Owner::new(group, endpoints))
        .collect()
}

/// One mapping owner's group, its attributes split once into those that keep
/// a column of their own and those its document carries, its value object
/// occurrences, and, when its root lays rows out as a document, the
/// structured column that carries them, value objects included.
struct Owner<'m> {
    group: TableGroup<'m>,
    document: Option<&'m str>,
    direct: Vec<Attribute<'m>>,
    resident: Vec<Attribute<'m>>,
    value_objects: Vec<ValueObject<'m>>,
}

impl<'m> Owner<'m> {
    fn new(group: TableGroup<'m>, endpoints: &Endpoints<'m>) -> Self {
        let document = match group.root.declared_storage() {
            Some(StorageLayout::Document { column }) => Some(column.as_ref()),
            Some(StorageLayout::Columns) | None => None,
        };
        let attributes = group
            .declarations
            .iter()
            .flat_map(EntityMetadata::declared_attributes);
        let (direct, resident) = match document {
            Some(_) => attributes.partition(|attribute| direct(&group, endpoints, attribute)),
            None => (attributes.collect(), Vec::new()),
        };
        let value_objects = group
            .declarations
            .iter()
            .flat_map(EntityMetadata::declared_value_objects)
            .collect();
        Self {
            group,
            document,
            direct,
            resident,
            value_objects,
        }
    }

    /// The table's column claims in diagnostic order: keys, the tag, the
    /// remaining direct attributes, the value objects' columns, then the
    /// structured column, which carries the value objects in their place. A
    /// framework-owned claim's element is the root's.
    fn claims(&self) -> impl Iterator<Item = (&'m str, ModelElement)> + '_ {
        let root = self.group.root.element();
        let (keys, rest): (Vec<&Attribute<'m>>, Vec<&Attribute<'m>>) = self
            .direct
            .iter()
            .partition(|attribute| attribute.is_primary_key());
        let attribute = |attribute: &Attribute<'m>| (attribute.column(), attribute.element());
        let documents = self
            .value_objects
            .iter()
            .filter(|_| self.document.is_none())
            .map(|value_object| (value_object.column(), value_object.element()));
        keys.into_iter()
            .map(attribute)
            .chain(self.group.tag_column.map(|tag| (tag, root.clone())))
            .chain(rest.into_iter().map(attribute))
            .chain(documents)
            .chain(self.document.map(|column| (column, root.clone())))
    }

    /// Each claim of a column an earlier claim already holds, related to the
    /// first.
    fn collisions(&self) -> Vec<StorageLayoutIssue> {
        let mut claimed: HashMap<&str, ModelElement> = HashMap::new();
        let table = self.group.table;
        self.claims()
            .filter_map(|(column, element)| match claimed.entry(column) {
                Entry::Vacant(vacant) => {
                    vacant.insert(element);
                    None
                }
                Entry::Occupied(occupied) => Some(Issue::new(
                    StorageLayoutCode::ColumnCollision,
                    element,
                    vec![occupied.get().clone()],
                    format!("the column {column} is already claimed in the table {table}"),
                )),
            })
            .collect()
    }
}

/// Whether the attribute keeps a column of its own under a document layout:
/// a key, a join end, an axis endpoint of the root, or an explicit version.
fn direct(group: &TableGroup<'_>, endpoints: &Endpoints<'_>, attribute: &Attribute<'_>) -> bool {
    attribute.is_primary_key()
        || attribute.optimistic_locking()
        || endpoints.joins(attribute)
        || group
            .root
            .declared_as_of_axes()
            .any(|axis| axis.start().id() == attribute.id() || axis.end().id() == attribute.id())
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
                let element =
                    ModelElement::Index(entity.identity().clone(), index.name().to_owned().into());
                index
                    .attributes()
                    .filter(|component| {
                        component.multiplicity() == Multiplicity::Many
                            || resident.contains(&component.id())
                    })
                    .map(move |component| {
                        Issue::new(
                            StorageLayoutCode::IndexOverDocumentMember,
                            element.clone(),
                            vec![component.element()],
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
