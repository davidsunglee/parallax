//! Row grouping: a read's fetched rows filed under the concrete entity
//! whose objects they decode to, each logical row once where its stored
//! values agree, and the logical rows observed unequally. A logical row is
//! one milestone: its family, its key and its start on each As-Of Axis.

use std::collections::HashMap;

use crate::WIRE_TYPE_KEY;
use crate::document_codec::same_json;
use crate::error::Error;
use crate::model::{DomainModel, EntityId, EntityMetadata, FieldPosition};
use crate::object_key::ModelObjectKey;
use crate::read_planning::ReadPlan;
use crate::row::FetchedCell;
use crate::temporal_read::TemporalEdge;
use crate::value::Value;

use super::rows::cell_refusal;
use super::{FetchedRows, IndexList, ObjectLocation, ObjectLocations, ordinal, read_index};

/// Where a fetched row is before it is decoded: the fetch that returned
/// it, and its index among that fetch's rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct RowLocation {
    pub(super) fetch: u32,
    pub(super) row: u32,
}

/// The rows of one concrete entity a read fetched, each logical row once:
/// the rows its arena's objects are decoded from, in object order.
pub(super) struct ConcreteRows {
    pub(super) entity: EntityId,
    rows: RowLocations,
}

enum RowLocations {
    /// Every row of the fetch at this index, in fetched order: the rows of
    /// a concrete one fetch alone reads.
    WholeFetch(u32),
    /// One location of each logical row, or of each unequal observation of
    /// one, in the order the fetches returned them.
    Deduplicated(Box<[RowLocation]>),
}

impl ConcreteRows {
    pub(super) fn len(&self, fetched_rows: &[FetchedRows]) -> usize {
        match &self.rows {
            RowLocations::WholeFetch(fetch) => fetched_rows[*fetch as usize].len(),
            RowLocations::Deduplicated(rows) => rows.len(),
        }
    }

    /// Where the row the object at `object` is decoded from was fetched.
    pub(super) fn at(&self, object: u32) -> RowLocation {
        match &self.rows {
            RowLocations::WholeFetch(fetch) => RowLocation {
                fetch: *fetch,
                row: object,
            },
            RowLocations::Deduplicated(rows) => rows[object as usize],
        }
    }
}

/// One logical row the read observed with unequal stored values: its key,
/// and the object each unequal observation of it is decoded to.
pub(super) struct FetchedRowConflict {
    pub(super) key: ModelObjectKey,
    pub(super) objects: Vec<ObjectLocation>,
}

/// What identifies a logical row within its family: its key, and for a
/// milestone its Edge, so that two milestones of one object never collapse.
type LogicalRowKey = (ModelObjectKey, Option<TemporalEdge>);

/// Each concrete entity's rows, in the order the read first reached it,
/// where each fetch's rows are as objects, and the logical rows observed
/// unequally.
pub(super) struct GroupedRows {
    pub(super) concrete_rows: Vec<ConcreteRows>,
    /// By fetch: where each of its rows will be as an object; none for one
    /// at a back reference, which reads nothing.
    pub(super) fetch_locations: Vec<Option<ObjectLocations>>,
    pub(super) conflicts: Vec<FetchedRowConflict>,
}

/// One concrete's rows while they are grouped: every row of one fetch, or
/// the rows listed.
struct PendingConcreteRows {
    entity: EntityId,
    whole_fetch: Option<u32>,
    listed: Vec<RowLocation>,
}

/// The rows `fetched_rows` holds, a fetch each of `plan`'s, grouped by
/// concrete entity. A family one fetch reads, every row of one concrete,
/// groups as that fetch's rows; the rows of any other family are filed
/// under each row's own concrete. Where several fetches read a family, its
/// rows are its logical rows, keyed as its root's key fields are: equal
/// stored values of one concrete are one object, every unequal observation
/// of one row is an object of its own concrete, and each such row is a
/// possible conflict. A milestone is a logical row of its own, keyed by its
/// Edge beside its key.
pub(super) fn group_by_concrete(
    model: &DomainModel,
    plan: &ReadPlan,
    fetched_rows: &[FetchedRows],
) -> Result<GroupedRows, Error> {
    let tree = plan.includes();
    let position_entity = |fetch: u32| tree.entity(plan.fetch(fetch).tree_position);
    let mut families: Vec<(EntityId, Vec<u32>)> = Vec::new();
    for fetch in
        (0..read_index(fetched_rows.len())).filter(|&fetch| plan.fetch(fetch).request.is_some())
    {
        let family = model
            .entity_by_id(position_entity(fetch))
            .family_root()
            .id();
        match families.iter_mut().find(|(root, _)| *root == family) {
            Some((_, fetches)) => fetches.push(fetch),
            None => families.push((family, vec![fetch])),
        }
    }
    let mut fetch_locations: Vec<Option<ObjectLocations>> =
        fetched_rows.iter().map(|_| None).collect();
    let mut pending: Vec<PendingConcreteRows> = Vec::new();
    let mut conflicts = Vec::new();
    for (family, fetches) in families {
        let single = |fetch: u32| {
            fetched_rows[fetch as usize].single_concrete(model.entity_by_id(position_entity(fetch)))
        };
        if let [fetch] = fetches[..]
            && let Some(entity) = single(fetch)
        {
            fetch_locations[fetch as usize] = Some(ObjectLocations::SingleConcrete {
                arena: read_index(pending.len()),
                objects: IndexList::First(read_index(fetched_rows[fetch as usize].len())),
            });
            pending.push(PendingConcreteRows {
                entity,
                whole_fetch: Some(fetch),
                listed: Vec::new(),
            });
            continue;
        }
        let root = model.entity_by_id(family);
        let keyed_rows = fetches.len() > 1;
        let mut keyed: HashMap<LogicalRowKey, Vec<ObjectLocation>> = HashMap::new();
        for fetch in fetches {
            let rows = &fetched_rows[fetch as usize];
            let declared = single(fetch).map(|concrete| arena_of(&mut pending, concrete));
            let mut locations = Vec::with_capacity(rows.len());
            for row in 0..rows.len() {
                let fetched = RowLocation {
                    fetch,
                    row: read_index(row),
                };
                let observed = keyed_rows
                    .then(|| compared_key(model, root, rows, row))
                    .flatten()
                    .map(|key| keyed.entry(key).or_default());
                locations.push(filed(model, fetched_rows, &mut pending, observed, fetched)?);
            }
            fetch_locations[fetch as usize] = Some(ObjectLocations::of(locations, declared));
        }
        conflicts.extend(
            keyed
                .into_iter()
                .filter(|(_, objects)| objects.len() > 1)
                .map(|((key, _), objects)| FetchedRowConflict { key, objects }),
        );
    }
    conflicts.sort_by_key(|conflict| ordinal(conflict.objects[0]));
    let concrete_rows = pending
        .into_iter()
        .map(|group| ConcreteRows {
            entity: group.entity,
            rows: group.whole_fetch.map_or_else(
                || RowLocations::Deduplicated(group.listed.into()),
                RowLocations::WholeFetch,
            ),
        })
        .collect();
    Ok(GroupedRows {
        concrete_rows,
        fetch_locations,
        conflicts,
    })
}

/// The logical row the row at `row` among `rows` is, keyed as its family's
/// root, `root`, keys it, where the row is compared with the other
/// observations of its logical row: none for a row whose key holds a null,
/// one of whose fields the provider cannot read, or a milestone whose
/// intervals its axes do not admit. Such a row is an object of its own, and
/// decoding it finds what its stored data holds.
fn compared_key(
    model: &DomainModel,
    root: EntityMetadata<'_>,
    rows: &FetchedRows,
    row: usize,
) -> Option<LogicalRowKey> {
    let fetched = rows.fetched_row(model, row);
    let key = ModelObjectKey::read(root, |field| fetched.stored(field)).ok()?;
    let edge = fetched.intervals().ok()?.map(|intervals| intervals.edge());
    (!key.values().contains(&Value::Null) && fetched.readable()).then_some((key, edge))
}

/// Where the row at `fetched` is as an object: an object of its concrete
/// whose row holds its stored values among `observed`, the objects its
/// logical row was decoded to so far, where the read compares its rows, or
/// else a new object of its concrete, which joins `observed`.
fn filed(
    model: &DomainModel,
    fetched_rows: &[FetchedRows],
    pending: &mut Vec<PendingConcreteRows>,
    observed: Option<&mut Vec<ObjectLocation>>,
    fetched: RowLocation,
) -> Result<ObjectLocation, Error> {
    let concrete = fetched_rows[fetched.fetch as usize].concrete(fetched.row as usize);
    let arena = arena_of(pending, concrete.entity);
    let held = observed.as_deref().map_or(Ok(None), |observed| {
        equal(model, fetched_rows, (pending, observed), (arena, fetched))
    })?;
    if let Some(held) = held {
        return Ok(held);
    }
    let listed = &mut pending[arena as usize].listed;
    listed.push(fetched);
    let location = ObjectLocation {
        arena,
        object: read_index(listed.len() - 1),
    };
    if let Some(observed) = observed {
        observed.push(location);
    }
    Ok(location)
}

/// The index of the arena decoded from the rows `pending` lists for
/// `concrete`, whose group is added, empty, where there is none yet.
fn arena_of(pending: &mut Vec<PendingConcreteRows>, concrete: EntityId) -> u32 {
    let found = pending
        .iter()
        .position(|group| group.entity == concrete && group.whole_fetch.is_none());
    read_index(found.unwrap_or_else(|| {
        pending.push(PendingConcreteRows {
            entity: concrete,
            whole_fetch: None,
            listed: Vec::new(),
        });
        pending.len() - 1
    }))
}

/// The first of `observed`, the objects one logical row was decoded to so
/// far, that is an object of the arena `arena` whose row holds the stored
/// values the row at `fetched` holds.
fn equal(
    model: &DomainModel,
    fetched_rows: &[FetchedRows],
    (pending, observed): (&[PendingConcreteRows], &[ObjectLocation]),
    (arena, fetched): (u32, RowLocation),
) -> Result<Option<ObjectLocation>, Error> {
    for &location in observed.iter().filter(|location| location.arena == arena) {
        let held = pending[arena as usize].listed[location.object as usize];
        if differing(model, fetched_rows, held, fetched)?.is_empty() {
            return Ok(Some(location));
        }
    }
    Ok(None)
}

/// What two fetched rows of one logical row disagree on: their concrete,
/// as the key that names it, or else each field whose stored values
/// differ, in field order.
pub(super) fn differing<'m>(
    model: &'m DomainModel,
    fetched_rows: &[FetchedRows],
    left: RowLocation,
    right: RowLocation,
) -> Result<Vec<&'m str>, Error> {
    let rows = |location: RowLocation| &fetched_rows[location.fetch as usize];
    let concrete = |location: RowLocation| rows(location).concrete(location.row as usize).entity;
    let entity = model.entity_by_id(concrete(left));
    let unlike = (concrete(left) != concrete(right)).then_some(WIRE_TYPE_KEY);
    let compared = unlike.map_or(entity.field_count(), |_| 0);
    let values = |location: RowLocation| {
        rows(location)
            .stored_values(model, location.row as usize)
            .map_err(cell_refusal)
    };
    let (left, right) = (values(left)?, values(right)?);
    let fields = left
        .iter()
        .zip(&right)
        .take(compared)
        .enumerate()
        .filter(|(_, (left, right))| !same_stored(left, right))
        .map(|(field, _)| entity.field_at(FieldPosition::new(field)).name());
    Ok(unlike.into_iter().chain(fields).collect())
}

/// Whether two stored values of one field are the same stored value: a
/// float that is not a number is the same as another such float, and a
/// document is the same where its JSON text writes the same structure.
fn same_stored(left: &FetchedCell, right: &FetchedCell) -> bool {
    let not_a_number = |value: &FetchedCell| {
        matches!(value, FetchedCell::Value(Value::Float32(float)) if float.is_nan())
            || matches!(value, FetchedCell::Value(Value::Float64(float)) if float.is_nan())
    };
    match (left, right) {
        (FetchedCell::Json(Some(left)), FetchedCell::Json(Some(right))) => same_json(left, right),
        _ => left == right || (not_a_number(left) && not_a_number(right)),
    }
}
