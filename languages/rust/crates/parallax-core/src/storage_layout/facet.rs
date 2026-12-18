//! The Storage Layout facet in three layers: each mapping owner's table and
//! its columns, each row-owning entity's mapping from field to column, and
//! the mapping one read statement builds from both.

use std::collections::{HashMap, HashSet};

use super::{Owner, owners};
use crate::inheritance::Families;
use crate::model::{
    Accepted, AttributeId, AttributeMetadata, Candidate, CandidateDomainModel, DocumentShape,
    EntityId, EntityMetadata, FieldMetadata, FieldPosition, FieldShape, InheritanceMetadata,
    Multiplicity, Name, Shapes, TemporalDimension, ValueObjectId, ValueObjectMetadata,
};
use crate::neutral_type::NeutralType;
use crate::relationship::Endpoints;
use crate::value::Value;

/// A column's position in its table's [`Table::columns`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ColumnPosition(usize);

impl ColumnPosition {
    #[must_use]
    pub fn index(self) -> usize {
        self.0
    }
}

/// Core's closed column tiers, in table order. Rust declares no audit
/// metadata, so its tier holds nothing and is not spelled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ColumnTier {
    Identity,
    Discriminator,
    Domain,
    Temporal,
    Document,
}

/// What a column stores.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ColumnType {
    /// A scalar of this type, a string at most `max_length` characters
    /// where one is declared.
    Scalar {
        neutral_type: NeutralType,
        max_length: Option<u32>,
    },
    /// A structured document: a value object, a scalar collection, or the
    /// column a document storage policy lays rows out in.
    Document,
}

/// One physical column of a table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Column {
    name: Name,
    data_type: ColumnType,
    nullable: bool,
    tier: ColumnTier,
}

impl Column {
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    #[must_use]
    pub fn data_type(&self) -> ColumnType {
        self.data_type
    }

    /// Whether the column admits null: the effective physical nullability
    /// every table definition states.
    #[must_use]
    pub fn nullable(&self) -> bool {
        self.nullable
    }

    #[must_use]
    pub fn tier(&self) -> ColumnTier {
        self.tier
    }
}

/// The physical table a mapping owner's declaration supplies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Table {
    mapping_owner: EntityId,
    columns: Box<[Column]>,
    primary_key: Box<[ColumnPosition]>,
    temporal_constraints: Option<TemporalConstraints>,
    document_root: Option<ColumnPosition>,
}

/// The columns one As-Of Axis of a temporal table's family root occupies in
/// the table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AxisColumns {
    dimension: TemporalDimension,
    start: ColumnPosition,
    end: ColumnPosition,
}

impl AxisColumns {
    #[must_use]
    pub fn dimension(self) -> TemporalDimension {
        self.dimension
    }

    #[must_use]
    pub fn start(self) -> ColumnPosition {
        self.start
    }

    #[must_use]
    pub fn end(self) -> ColumnPosition {
        self.end
    }
}

/// A temporal table's history constraints: each axis's interval check, and
/// the exclusion refusing two rows of one logical key that overlap on every
/// axis at once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemporalConstraints {
    logical_key: Box<[ColumnPosition]>,
    valid: Option<AxisColumns>,
    transaction: AxisColumns,
}

impl TemporalConstraints {
    /// The primary key's columns without the axis ends, in key order: the
    /// columns the exclusion compares for equality, never the tag.
    #[must_use]
    pub fn logical_key(&self) -> &[ColumnPosition] {
        &self.logical_key
    }

    #[must_use]
    pub fn valid(&self) -> Option<AxisColumns> {
        self.valid
    }

    #[must_use]
    pub fn transaction(&self) -> AxisColumns {
        self.transaction
    }

    /// Each axis, in canonical order: Valid Time, where declared, then
    /// Transaction Time.
    pub fn axes(&self) -> impl Iterator<Item = AxisColumns> + use<> {
        self.valid.into_iter().chain([self.transaction])
    }
}

impl Table {
    /// The entity whose declaration supplies the table.
    #[must_use]
    pub fn mapping_owner(&self) -> EntityId {
        self.mapping_owner
    }

    /// The table's columns, in table order.
    #[must_use]
    pub fn columns(&self) -> &[Column] {
        &self.columns
    }

    /// The physical primary key: the columns of the family's derived
    /// primary-key index, in its order.
    #[must_use]
    pub fn primary_key(&self) -> &[ColumnPosition] {
        &self.primary_key
    }

    /// The history constraints, where the family the table stores declares
    /// an As-Of Axis.
    #[must_use]
    pub fn temporal_constraints(&self) -> Option<&TemporalConstraints> {
        self.temporal_constraints.as_ref()
    }

    /// The shared structured column whose every row the table requires to
    /// hold a JSON object, where its rows lay their fields out as a
    /// document: core's Document root constraint.
    #[must_use]
    pub fn document_root(&self) -> Option<ColumnPosition> {
        self.document_root
    }

    #[must_use]
    pub fn column(&self, position: ColumnPosition) -> &Column {
        &self.columns[position.index()]
    }

    /// The column holding each row's tag, where a table-per-hierarchy family
    /// shares the table.
    pub(crate) fn tag_column(&self) -> Option<ColumnPosition> {
        self.columns
            .iter()
            .position(|column| column.tier == ColumnTier::Discriminator)
            .map(ColumnPosition)
    }
}

/// Every mapping owner's table and every row-owning entity's mapping, by
/// entity, and the shape of every value object occurrence, which a dormant
/// position's occurrences have though no mapping stores them.
#[derive(Debug)]
pub(crate) struct StorageLayoutFacet {
    tables: Vec<Option<Table>>,
    mappings: Vec<Option<EntityMappingData>>,
    value_objects: HashMap<ValueObjectId, FieldShape>,
}

#[derive(Debug)]
struct EntityMappingData {
    mapping_owner: EntityId,
    /// Each field's place, by field position.
    places: Box<[Place]>,
    /// Each field that has a column, with it, in table order.
    stored_fields: Box<[(FieldPosition, ColumnPosition)]>,
    /// The structured column the entity's document-resident fields share,
    /// where its rows lay them out as a document.
    shared: Option<SharedDocumentData>,
}

/// Where one field is stored: in a column of its own, with its shape, or
/// in the shared document, at its index among the document's fields.
#[derive(Debug)]
enum Place {
    Column(ColumnPosition, FieldShape),
    Shared(usize),
}

#[derive(Debug)]
struct SharedDocumentData {
    column: ColumnPosition,
    shape: DocumentShape,
    fields: Box<[FieldPosition]>,
}

/// Where one field of an entity is stored: a column of its own, or a key
/// of the shared structured column its rows lay their document-resident
/// fields out in. A path into a value object continues below either with
/// the names its own path holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldPlacement<'m> {
    Column(&'m Column),
    DocumentKey { column: &'m Column, key: &'m str },
}

impl<'m> FieldPlacement<'m> {
    /// The field's own column; none for a key of the shared document.
    #[must_use]
    pub fn column(self) -> Option<&'m Column> {
        match self {
            Self::Column(column) => Some(column),
            Self::DocumentKey { .. } => None,
        }
    }
}

/// The shared structured column of an entity whose rows lay their fields
/// out as a document: the column, the shape of the document it holds, and
/// the entity's field each of the shape's fields is, in the shape's order.
/// Another concrete's keys in a shared table are undeclared in this one's.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SharedDocument<'m> {
    pub(crate) column: ColumnPosition,
    pub(crate) shape: &'m DocumentShape,
    pub(crate) fields: &'m [FieldPosition],
}

/// How one row-owning entity's fields are stored in its mapping owner's
/// table, as a `Copy` cursor over the accepted model.
#[derive(Debug, Clone, Copy)]
pub struct EntityMapping<'m> {
    data: &'m EntityMappingData,
    facet: &'m StorageLayoutFacet,
}

impl<'m> EntityMapping<'m> {
    /// The table the entity's rows are stored in.
    #[must_use]
    #[expect(
        clippy::missing_panics_doc,
        reason = "compilation gives every mapping owner its table"
    )]
    pub fn table(&self) -> &'m Table {
        #[expect(
            clippy::expect_used,
            reason = "compilation gives every mapping owner its table"
        )]
        self.facet.tables[self.data.mapping_owner.index()]
            .as_ref()
            .expect("a mapping names a mapping owner's table")
    }

    /// Where `field` is stored: the one answer every read, write and
    /// filter of it asks for.
    #[must_use]
    pub fn placement(&self, field: FieldPosition) -> FieldPlacement<'m> {
        let table = self.table();
        match &self.data.places[field.index()] {
            Place::Column(column, _) => FieldPlacement::Column(table.column(*column)),
            Place::Shared(index) => {
                let shared = self.shared();
                FieldPlacement::DocumentKey {
                    column: table.column(shared.column),
                    key: shared.shape.fields()[*index].name(),
                }
            }
        }
    }

    /// Each field that has a column of its own, with that column, in table
    /// order: the one order the reads and writes of the entity's rows name
    /// its columns in.
    pub(crate) fn stored_fields(
        &self,
    ) -> impl Iterator<Item = (FieldPosition, ColumnPosition)> + use<'m> {
        self.data.stored_fields.iter().copied()
    }

    /// The shared structured column, where the entity's rows lay their
    /// fields out as a document.
    pub(crate) fn shared_document(&self) -> Option<SharedDocument<'m>> {
        self.data.shared.as_ref().map(|shared| SharedDocument {
            column: shared.column,
            shape: &shared.shape,
            fields: &shared.fields,
        })
    }

    /// The index of `field` among the shared document's fields, where the
    /// document holds it.
    pub(crate) fn resident(&self, field: FieldPosition) -> Option<usize> {
        match self.data.places[field.index()] {
            Place::Shared(index) => Some(index),
            Place::Column(..) => None,
        }
    }

    /// The shape of `field`: what it holds and, for a value object, how
    /// its fields nest.
    #[must_use]
    pub fn shape(&self, field: FieldPosition) -> &'m FieldShape {
        match &self.data.places[field.index()] {
            Place::Column(_, shape) => shape,
            Place::Shared(index) => &self.shared().shape.fields()[*index],
        }
    }

    /// The columns a read of the entity's rows selects, in table order:
    /// each field's own, and the shared structured column.
    fn read_columns(&self) -> impl Iterator<Item = ColumnPosition> + use<'m> {
        self.stored_fields()
            .map(|(_, column)| column)
            .chain(self.data.shared.as_ref().map(|shared| shared.column))
    }

    /// The column `field` is read from: its own, or the shared document.
    fn field_column(&self, field: FieldPosition) -> ColumnPosition {
        match &self.data.places[field.index()] {
            Place::Column(column, _) => *column,
            Place::Shared(_) => self.shared().column,
        }
    }

    /// The field whose own column `column` is; none for the shared
    /// document.
    fn column_field(&self, column: ColumnPosition) -> Option<FieldPosition> {
        self.stored_fields()
            .find(|&(_, stored)| stored == column)
            .map(|(field, _)| field)
    }

    /// The shared document, which every document-resident field has.
    fn shared(&self) -> SharedDocument<'m> {
        self.shared_document().unwrap_or_else(|| unreachable!())
    }
}

impl<'m> EntityMetadata<'m, Accepted> {
    /// How the entity's rows are stored, if it owns rows: absent for an
    /// abstract position of an inheritance family.
    #[must_use]
    pub fn mapping(&self) -> Option<EntityMapping<'m>> {
        let facet = &self.facets().layout;
        facet.mappings[self.id().index()]
            .as_ref()
            .map(|data| EntityMapping { data, facet })
    }

    /// Whether a shared document holds `field` in the rows of a concrete a
    /// read of the entity selects.
    pub(crate) fn document_resident(&self, field: FieldPosition) -> bool {
        self.concretes()
            .filter_map(|concrete| concrete.mapping())
            .any(|mapping| mapping.resident(field).is_some())
    }

    /// The shape of `value_object`, one of the entity's occurrences.
    pub(crate) fn value_object_shape(
        &self,
        value_object: ValueObjectMetadata<'_>,
    ) -> &'m FieldShape {
        &self.facets().layout.value_objects[&value_object.id()]
    }

    /// The physical table the entity's declaration supplies, if it is a
    /// mapping owner, which a binding places.
    #[must_use]
    pub fn owned_table(&self) -> Option<&'m Table> {
        self.facets().layout.tables[self.id().index()].as_ref()
    }

    /// The cells a read of the entity selecting `selected`, concretes at or
    /// below it in canonical order, answers for a stored row of `concrete`,
    /// one of them, in result order: each the value `stored` gives the
    /// column of `concrete`'s table it reads, null where that table stores
    /// none, the tag in an abstract read's tag cell, and last, where the
    /// selected concretes are stored in tables of their own, the variant
    /// spelling naming `concrete`. A concrete the read does not select
    /// answers no cell.
    pub fn read_cells<C: From<Value>>(
        &self,
        selected: &[EntityMetadata<'m>],
        concrete: EntityMetadata<'m>,
        mut stored: impl FnMut(&'m Column) -> C,
    ) -> Vec<C> {
        let selected: Vec<EntityId> = selected.iter().map(EntityMetadata::id).collect();
        if selected.is_empty() {
            return Vec::new();
        }
        let mapping = ConcreteSelectionMapping::of(*self, &selected);
        let Some(mapped) = mapping
            .concretes()
            .iter()
            .find(|mapped| mapped.entity == concrete.id())
        else {
            return Vec::new();
        };
        let table = &mapping.tables()[mapped.table];
        let tag = concrete.placement().and_then(|placement| placement.tag());
        let mut cells: Vec<C> = (0..mapping.cells())
            .map(|cell| match (mapping.tag_cell() == Some(cell), tag) {
                (true, Some(tag)) => C::from(tag.clone()),
                _ => table
                    .column(cell)
                    .map_or_else(|| C::from(Value::Null), &mut stored),
            })
            .collect();
        if mapping.tables().len() > 1 {
            let variant = concrete
                .placement()
                .and_then(|placement| placement.variant());
            cells.push(C::from(
                variant.map_or(Value::Null, |variant| Value::String(variant.to_owned())),
            ));
        }
        cells
    }

    /// Whether the entity is a mapping owner.
    #[must_use]
    pub fn owns_table(&self) -> bool {
        self.owned_table().is_some()
    }
}

/// How the rows of the concretes one read statement selects line up in its
/// result: each table it reads, with the column each result cell takes from
/// it, where each concrete's fields land among those cells, and the cell
/// telling a row's concrete where several may share the table.
#[derive(Debug)]
pub(crate) struct ConcreteSelectionMapping<'m> {
    tables: Box<[MappedTable<'m>]>,
    concretes: Box<[MappedConcrete]>,
    tag_cell: Option<usize>,
}

/// One table a read statement selects from, and the column each result cell
/// takes from it, or none where the table stores no column for the cell.
#[derive(Debug)]
pub(crate) struct MappedTable<'m> {
    pub(crate) table: &'m Table,
    pub(crate) cell_columns: Box<[Option<ColumnPosition>]>,
}

impl<'m> MappedTable<'m> {
    /// The column the table gives result cell `cell`, if it has one.
    pub(crate) fn column(&self, cell: usize) -> Option<&'m Column> {
        self.cell_columns[cell].map(|position| self.table.column(position))
    }
}

/// One concrete a read statement's rows may be, the table it reads them
/// from, by its place among the mapping's tables, each of its fields'
/// result cell, by field position, and its shared document's, where its
/// rows lay fields out in one, whether or not it holds any.
#[derive(Debug, Clone)]
pub(crate) struct MappedConcrete {
    pub(crate) entity: EntityId,
    pub(crate) table: usize,
    pub(crate) field_cells: Box<[usize]>,
    pub(crate) shared_cell: Option<usize>,
}

impl<'m> ConcreteSelectionMapping<'m> {
    /// The mapping of a read of the `selected` concretes of `entity`, at
    /// least one. Concretes sharing one table
    /// read the columns of that table storing a field of at least one of
    /// them, one cell each in table order, the shared structured column
    /// among them, and for an abstract position the tag column besides, so
    /// a concrete's read projects neither its tag column nor a sibling's
    /// columns. Concretes of a family storing each one in a table of its
    /// own read one cell per declared field any of them stores in a column
    /// of its own, and one for their shared structured columns, ordered as
    /// a table orders its columns, by tier and then by the family's
    /// declaration sequence, and each table gives a cell its own column or
    /// none. Every document-resident field is read from its shared
    /// column's cell.
    pub(crate) fn of(entity: EntityMetadata<'m>, selected: &[EntityId]) -> Self {
        let mappings: Vec<(EntityMetadata<'m>, EntityMapping<'m>)> = selected
            .iter()
            .map(|&concrete| {
                let concrete = entity.entity_by_id(concrete);
                #[expect(clippy::expect_used, reason = "a concrete owns rows")]
                let mapping = concrete.mapping().expect("a concrete owns rows");
                (concrete, mapping)
            })
            .collect();
        let shared_table = entity
            .placement()
            .is_some_and(|placement| placement.table_per_hierarchy());
        if shared_table || mappings.len() == 1 {
            Self::shared(entity, &mappings)
        } else {
            Self::per_concrete(entity, &mappings)
        }
    }

    /// The mapping of concretes whose rows one table stores.
    fn shared(
        entity: EntityMetadata<'m>,
        mappings: &[(EntityMetadata<'m>, EntityMapping<'m>)],
    ) -> Self {
        let table = mappings[0].1.table();
        let tag = table.tag_column().filter(|_| entity.is_abstract());
        let stored: HashSet<ColumnPosition> = mappings
            .iter()
            .flat_map(|(_, mapping)| mapping.read_columns())
            .chain(tag)
            .collect();
        let cell_columns: Vec<ColumnPosition> = (0..table.columns().len())
            .map(ColumnPosition)
            .filter(|column| stored.contains(column))
            .collect();
        let cells: HashMap<ColumnPosition, usize> = cell_columns
            .iter()
            .enumerate()
            .map(|(cell, &column)| (column, cell))
            .collect();
        let concretes = mappings
            .iter()
            .map(|&(concrete, mapping)| {
                MappedConcrete::of(concrete, 0, mapping, |column| cells[&column])
            })
            .collect();
        Self {
            tables: Box::new([MappedTable {
                table,
                cell_columns: cell_columns.into_iter().map(Some).collect(),
            }]),
            concretes,
            tag_cell: tag.map(|column| cells[&column]),
        }
    }

    /// The mapping of concretes each stored in a table of its own, one table
    /// each in the concretes' order.
    fn per_concrete(
        entity: EntityMetadata<'m>,
        mappings: &[(EntityMetadata<'m>, EntityMapping<'m>)],
    ) -> Self {
        #[expect(
            clippy::expect_used,
            reason = "only a family stores rows in several tables"
        )]
        let placement = entity.placement().expect("a family member");
        let declared = |concrete: EntityMetadata<'m>, mapping: EntityMapping<'m>, column| {
            let field = mapping.column_field(column);
            let rank = |owner: EntityId| placement.declaration_rank(owner);
            let declared = match field.map(|field| concrete.field_at(field)) {
                Some(FieldMetadata::Attribute(attribute)) => {
                    let id = attribute.id();
                    Declared::Attribute(rank(id.entity), id.position)
                }
                Some(FieldMetadata::ValueObject(value_object)) => {
                    let id = value_object.id();
                    Declared::ValueObject(rank(id.entity), id.position)
                }
                None => Declared::Document,
            };
            (mapping.table().column(column).tier, declared)
        };
        let mut cells: Vec<(ColumnTier, Declared)> = mappings
            .iter()
            .flat_map(|&(concrete, mapping)| {
                mapping
                    .read_columns()
                    .map(move |column| declared(concrete, mapping, column))
            })
            .collect();
        cells.sort_unstable();
        cells.dedup();
        let cell_of: HashMap<(ColumnTier, Declared), usize> = cells
            .iter()
            .enumerate()
            .map(|(cell, &cell_key)| (cell_key, cell))
            .collect();
        let tables = mappings
            .iter()
            .map(|&(concrete, mapping)| {
                let mut cell_columns = vec![None; cells.len()];
                for column in mapping.read_columns() {
                    cell_columns[cell_of[&declared(concrete, mapping, column)]] = Some(column);
                }
                MappedTable {
                    table: mapping.table(),
                    cell_columns: cell_columns.into(),
                }
            })
            .collect();
        let concretes = mappings
            .iter()
            .enumerate()
            .map(|(table, &(concrete, mapping))| {
                MappedConcrete::of(concrete, table, mapping, |column| {
                    cell_of[&declared(concrete, mapping, column)]
                })
            })
            .collect();
        Self {
            tables,
            concretes,
            tag_cell: None,
        }
    }

    pub(crate) fn tables(&self) -> &[MappedTable<'m>] {
        &self.tables
    }

    pub(crate) fn concretes(&self) -> &[MappedConcrete] {
        &self.concretes
    }

    /// The cell holding each row's tag, which an abstract position's read
    /// of a shared table projects to tell its rows' concretes apart.
    pub(crate) fn tag_cell(&self) -> Option<usize> {
        self.tag_cell
    }

    /// How many cells each table's rows take in the result.
    pub(crate) fn cells(&self) -> usize {
        self.tables[0].cell_columns.len()
    }
}

impl MappedConcrete {
    /// `concrete`, read from the mapping's table at `table` through its
    /// `mapping`, each field at the cell `cell` gives the column storing
    /// it, a document-resident field at its shared document's.
    fn of(
        concrete: EntityMetadata<'_>,
        table: usize,
        mapping: EntityMapping<'_>,
        cell: impl Fn(ColumnPosition) -> usize,
    ) -> Self {
        Self {
            entity: concrete.id(),
            table,
            field_cells: (0..concrete.field_count())
                .map(|field| cell(mapping.field_column(FieldPosition::new(field))))
                .collect(),
            shared_cell: mapping.shared_document().map(|shared| cell(shared.column)),
        }
    }
}

/// What a cell of a union of concrete tables holds, the same in every
/// branch: an attribute's column or a value object's, by its declaring
/// entity's place in the family's declaration sequence and its position
/// there, or the shared structured column. Ordered by tier first, cells
/// follow the order a table's claims take.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Declared {
    Attribute(usize, usize),
    ValueObject(usize, usize),
    Document,
}

/// A column claim before the stable partition by tier.
struct Claim {
    column: Name,
    tier: ColumnTier,
    data_type: ColumnType,
    contributor: Contributor,
    nullable: bool,
}

/// What a claim's column stores, before it is expressed in one entity's
/// fields: formation's classification, which the accepted model drops.
#[derive(Clone)]
enum Contributor {
    Attribute(AttributeId),
    /// A value object occurrence, by its declaration: disjoint siblings may
    /// each declare an occurrence of one name.
    ValueObject(ValueObjectId, Name),
    Discriminator,
    Document,
}

/// The facet of a candidate every Rule Set accepted.
pub(crate) fn compile<'m>(
    candidate: &'m CandidateDomainModel,
    families: &Families<'m>,
    endpoints: &Endpoints<'m>,
) -> StorageLayoutFacet {
    let groups = owners(candidate, families, endpoints);
    let mut tables = HashMap::new();
    let mut mappings = HashMap::new();
    let mut shapes = Shapes::default();
    for owner in &groups {
        let claims = owner.ordered_claims();
        let row_owners: Vec<RowOwner<'_>> = owner
            .group
            .declarations
            .iter()
            .filter(|entity| owns_rows(entity))
            .map(|&entity| RowOwner::of(entity))
            .collect();
        let mapping_owner = owner.group.owner.id();
        mappings.extend(row_owners.iter().map(|row_owner| {
            (
                row_owner.entity.id(),
                row_owner.mapping(mapping_owner, &claims, &mut shapes),
            )
        }));
        let (primary_key, temporal_constraints) = keys(owner.group.root, &claims);
        let document_root = claims
            .iter()
            .position(|claim| matches!(claim.contributor, Contributor::Document))
            .map(ColumnPosition);
        let columns = claims
            .into_iter()
            .map(|claim| Column {
                nullable: claim.nullable
                    || !row_owners
                        .iter()
                        .all(|other| other.holds(&claim.contributor)),
                name: claim.column,
                data_type: claim.data_type,
                tier: claim.tier,
            })
            .collect();
        tables.insert(
            mapping_owner,
            Table {
                mapping_owner,
                columns,
                primary_key,
                temporal_constraints,
                document_root,
            },
        );
    }
    let mut value_objects = HashMap::new();
    for value_object in candidate
        .entities()
        .flat_map(|entity| entity.value_objects())
    {
        value_objects
            .entry(value_object.id())
            .or_insert_with(|| shapes.value_object(value_object));
    }
    StorageLayoutFacet {
        tables: candidate
            .entities()
            .map(|entity| tables.remove(&entity.id()))
            .collect(),
        mappings: candidate
            .entities()
            .map(|entity| mappings.remove(&entity.id()))
            .collect(),
        value_objects,
    }
}

type Entity<'m> = EntityMetadata<'m, Candidate>;

/// Whether rows of the entity are stored: it is standalone or a concrete
/// subtype.
fn owns_rows(entity: &Entity<'_>) -> bool {
    matches!(
        entity.inheritance(),
        None | Some(InheritanceMetadata::ConcreteSubtype { .. })
    )
}

/// The table's physical primary key, the columns `claims` give the
/// attributes of `root`'s derived primary-key index, and its history
/// constraints, where `root` declares an As-Of Axis. Each axis selects the
/// columns of the root's own endpoint attributes, so every table of a family
/// carries the root's axes over its own columns.
fn keys(
    root: Entity<'_>,
    claims: &[Claim],
) -> (Box<[ColumnPosition]>, Option<TemporalConstraints>) {
    let columns: HashMap<AttributeId, ColumnPosition> = claims
        .iter()
        .enumerate()
        .filter_map(|(position, claim)| match claim.contributor {
            Contributor::Attribute(id) => Some((id, ColumnPosition(position))),
            _ => None,
        })
        .collect();
    let column = |attribute: AttributeMetadata<'_>| columns.get(&attribute.id()).copied();
    let primary_key: Box<[ColumnPosition]> = root
        .primary_key_index()
        .into_iter()
        .flat_map(|index| index.attributes())
        .filter_map(column)
        .collect();
    let axes: Vec<AxisColumns> = root
        .declared_as_of_axes()
        .filter_map(|axis| {
            Some(AxisColumns {
                dimension: axis.dimension(),
                start: column(axis.start())?,
                end: column(axis.end())?,
            })
        })
        .collect();
    let on = |dimension: TemporalDimension| {
        axes.iter()
            .copied()
            .find(|axis| axis.dimension == dimension)
    };
    let constraints =
        on(TemporalDimension::TransactionTime).map(|transaction| TemporalConstraints {
            logical_key: primary_key
                .iter()
                .copied()
                .filter(|key| axes.iter().all(|axis| axis.end != *key))
                .collect(),
            valid: on(TemporalDimension::ValidTime),
            transaction,
        });
    (primary_key, constraints)
}

/// What an attribute's own column stores.
fn attribute_type(attribute: &AttributeMetadata<'_>) -> ColumnType {
    match attribute.multiplicity() {
        Multiplicity::One => ColumnType::Scalar {
            neutral_type: attribute.neutral_type(),
            max_length: attribute.max_length(),
        },
        Multiplicity::Many => ColumnType::Document,
    }
}

impl Owner<'_> {
    /// The table's claims in table order: the declaration sequence partitioned
    /// stably by tier, the structured column last.
    fn ordered_claims(&self) -> Vec<Claim> {
        let axes: Vec<(AttributeId, AttributeId)> = self
            .group
            .root
            .declared_as_of_axes()
            .map(|axis| (axis.start().id(), axis.end().id()))
            .collect();
        let attributes = self.direct.iter().map(|attribute| {
            let id = attribute.id();
            let temporal = axes.iter().any(|&(start, end)| id == start || id == end);
            let tier = if attribute.is_primary_key() {
                ColumnTier::Identity
            } else if temporal {
                ColumnTier::Temporal
            } else if attribute.multiplicity() == Multiplicity::Many {
                ColumnTier::Document
            } else {
                ColumnTier::Domain
            };
            let in_key = attribute.is_primary_key() || axes.iter().any(|&(_, end)| id == end);
            Claim {
                column: attribute.column().to_owned().into(),
                tier,
                data_type: attribute_type(attribute),
                contributor: Contributor::Attribute(id),
                nullable: attribute.nullable() && !in_key,
            }
        });
        let value_objects = self
            .value_objects
            .iter()
            .filter(|_| self.document.is_none())
            .map(|value_object| Claim {
                column: value_object.column().to_owned().into(),
                tier: ColumnTier::Document,
                data_type: ColumnType::Document,
                contributor: Contributor::ValueObject(
                    value_object.id(),
                    value_object.name().to_owned().into(),
                ),
                nullable: value_object.nullable(),
            });
        let tag = self.group.tag_column.map(|column| Claim {
            column: column.to_owned().into(),
            tier: ColumnTier::Discriminator,
            data_type: ColumnType::Scalar {
                neutral_type: NeutralType::String,
                max_length: None,
            },
            contributor: Contributor::Discriminator,
            nullable: false,
        });
        let document = self.document.map(|column| Claim {
            column: column.to_owned().into(),
            tier: ColumnTier::Document,
            data_type: ColumnType::Document,
            contributor: Contributor::Document,
            nullable: false,
        });
        let mut claims: Vec<Claim> = attributes.chain(value_objects).chain(tag).collect();
        claims.sort_by_key(|claim| claim.tier);
        claims.into_iter().chain(document).collect()
    }
}

/// An entity whose rows the table stores, and its fields by attribute and
/// by value object occurrence.
struct RowOwner<'m> {
    entity: Entity<'m>,
    fields: HashMap<AttributeId, FieldPosition>,
    value_objects: HashMap<ValueObjectId, FieldPosition>,
}

impl<'m> RowOwner<'m> {
    fn of(entity: Entity<'m>) -> Self {
        let fields = entity
            .attributes()
            .enumerate()
            .map(|(position, attribute)| (attribute.id(), FieldPosition::new(position)))
            .collect();
        let attributes = entity.attributes().count();
        let value_objects = entity
            .value_objects()
            .enumerate()
            .map(|(position, value_object)| {
                (value_object.id(), FieldPosition::new(attributes + position))
            })
            .collect();
        Self {
            entity,
            fields,
            value_objects,
        }
    }

    /// Whether the entity's rows fill the claim's column.
    fn holds(&self, contributor: &Contributor) -> bool {
        match contributor {
            Contributor::Attribute(id) => self.fields.contains_key(id),
            Contributor::ValueObject(id, name) => self
                .entity
                .value_object(name)
                .is_some_and(|value_object| value_object.id() == *id),
            Contributor::Discriminator | Contributor::Document => true,
        }
    }

    /// Each of the entity's fields' place among `claims`, its column in
    /// table order or its key in the shared document, and each field's
    /// shape, which `shapes` builds once per value object shape.
    fn mapping(
        &self,
        mapping_owner: EntityId,
        claims: &[Claim],
        shapes: &mut Shapes,
    ) -> EntityMappingData {
        let stored_fields: Box<[(FieldPosition, ColumnPosition)]> = claims
            .iter()
            .enumerate()
            .filter_map(|(position, claim)| {
                let field = match &claim.contributor {
                    Contributor::Attribute(id) => self.fields.get(id),
                    Contributor::ValueObject(id, _) => self.value_objects.get(id),
                    Contributor::Discriminator | Contributor::Document => None,
                };
                field.map(|&field| (field, ColumnPosition(position)))
            })
            .collect();
        let mut columns = vec![None; self.entity.field_count()];
        for &(field, column) in &stored_fields {
            columns[field.index()] = Some(column);
        }
        let field_shapes: Vec<FieldShape> = self
            .entity
            .attributes()
            .map(FieldShape::attribute)
            .collect::<Vec<_>>()
            .into_iter()
            .chain(
                self.entity
                    .value_objects()
                    .map(|value_object| shapes.value_object(value_object)),
            )
            .collect();
        // A field with no column of its own is the shared document's next.
        let mut resident = Vec::new();
        let mut places = Vec::with_capacity(columns.len());
        for (column, shape) in columns.into_iter().zip(field_shapes) {
            places.push(if let Some(column) = column {
                Place::Column(column, shape)
            } else {
                resident.push(shape);
                Place::Shared(resident.len() - 1)
            });
        }
        let shared = claims
            .iter()
            .position(|claim| matches!(claim.contributor, Contributor::Document))
            .map(|column| SharedDocumentData {
                column: ColumnPosition(column),
                shape: DocumentShape::of(resident),
                fields: places
                    .iter()
                    .enumerate()
                    .filter(|(_, place)| matches!(place, Place::Shared(_)))
                    .map(|(field, _)| FieldPosition::new(field))
                    .collect(),
            });
        EntityMappingData {
            mapping_owner,
            places: places.into(),
            stored_fields,
            shared,
        }
    }
}
