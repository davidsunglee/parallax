//! Row grouping: a read's fetched rows filed under the concrete entity
//! whose objects they decode to, each logical row once where its stored
//! values agree, and the logical rows observed unequally. A logical row is
//! one milestone: its family, its key and its start on each As-Of Axis.

use std::collections::HashMap;

use crate::WIRE_TYPE_KEY;
use crate::document_codec::same_json;
use crate::error::Error;
use crate::model::{DomainModel, EntityId, EntityMetadata, FieldPosition};
use crate::read_planning::ReadPlan;
use crate::temporal_read::TemporalEdge;
use crate::value::{FetchedCell, ObjectKey, Value};

use super::rows::cell_refusal;
use super::{FetchRows, IndexList, ObjectLocation, ObjectLocations, ordinal, read_index};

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
    /// Every row the fetch at this index returned, in fetched order: the
    /// rows of a concrete one fetch alone reads.
    WholeFetch(u32),
    /// One location of each logical row, or of each unequal observation of
    /// one, in the order the fetches returned them.
    Deduplicated(Box<[RowLocation]>),
}

impl ConcreteRows {
    pub(super) fn len(&self, fetch_rows: &[FetchRows]) -> usize {
        match &self.rows {
            RowLocations::WholeFetch(fetch) => fetch_rows[*fetch as usize].len(),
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
    pub(super) key: ObjectKey,
    pub(super) objects: Vec<ObjectLocation>,
}

/// What identifies a logical row within its family: its key, and for a
/// milestone its Edge, so that two milestones of one object never collapse.
type LogicalRow = (ObjectKey, Option<TemporalEdge>);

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
struct PendingArena {
    entity: EntityId,
    whole_fetch: Option<u32>,
    listed: Vec<RowLocation>,
}

/// The rows `fetch_rows` holds, a fetch each of `plan`'s, grouped by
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
    fetch_rows: &[FetchRows],
) -> Result<GroupedRows, Error> {
    let tree = plan.includes();
    let position_entity = |fetch: u32| tree.entity(plan.fetch(fetch).tree_position);
    let mut families: Vec<(EntityId, Vec<u32>)> = Vec::new();
    for fetch in
        (0..read_index(fetch_rows.len())).filter(|&fetch| plan.fetch(fetch).request.is_some())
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
        fetch_rows.iter().map(|_| None).collect();
    let mut arenas: Vec<PendingArena> = Vec::new();
    let mut conflicts = Vec::new();
    for (family, fetches) in families {
        let single = |fetch: u32| {
            fetch_rows[fetch as usize].single_concrete(model.entity_by_id(position_entity(fetch)))
        };
        if let [fetch] = fetches[..]
            && let Some(entity) = single(fetch)
        {
            fetch_locations[fetch as usize] = Some(ObjectLocations::SingleConcrete {
                arena: read_index(arenas.len()),
                objects: IndexList::First(read_index(fetch_rows[fetch as usize].len())),
            });
            arenas.push(PendingArena {
                entity,
                whole_fetch: Some(fetch),
                listed: Vec::new(),
            });
            continue;
        }
        let root = model.entity_by_id(family);
        let keyed_rows = fetches.len() > 1;
        let mut keyed: HashMap<LogicalRow, Vec<ObjectLocation>> = HashMap::new();
        for fetch in fetches {
            let rows = &fetch_rows[fetch as usize];
            let declared = single(fetch).map(|concrete| arena_of(&mut arenas, concrete));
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
                locations.push(filed(model, fetch_rows, &mut arenas, observed, fetched)?);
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
    let concrete_rows = arenas
        .into_iter()
        .map(|arena| ConcreteRows {
            entity: arena.entity,
            rows: arena.whole_fetch.map_or_else(
                || RowLocations::Deduplicated(arena.listed.into()),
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
    rows: &FetchRows,
    row: usize,
) -> Option<LogicalRow> {
    let fetched = rows.fetched_row(model, row);
    let key = ObjectKey::read(root, |field| fetched.stored(field)).ok()?;
    let edge = fetched.intervals().ok()?.map(|intervals| intervals.edge());
    (!key.values().contains(&Value::Null) && fetched.readable()).then_some((key, edge))
}

/// Where the row at `fetched` is as an object: an object of its concrete
/// whose row holds its stored values among `observed`, the objects its
/// logical row was decoded to so far, where the read compares its rows, or
/// else a new object of its concrete, which joins `observed`.
fn filed(
    model: &DomainModel,
    fetch_rows: &[FetchRows],
    arenas: &mut Vec<PendingArena>,
    observed: Option<&mut Vec<ObjectLocation>>,
    fetched: RowLocation,
) -> Result<ObjectLocation, Error> {
    let concrete = fetch_rows[fetched.fetch as usize].concrete(fetched.row as usize);
    let arena = arena_of(arenas, concrete.entity);
    let held = observed.as_deref().map_or(Ok(None), |observed| {
        equal(model, fetch_rows, (arenas, observed), (arena, fetched))
    })?;
    if let Some(held) = held {
        return Ok(held);
    }
    let listed = &mut arenas[arena as usize].listed;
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

/// The arena of `concrete` among `arenas` that lists its rows, added where
/// the read has listed none yet.
fn arena_of(arenas: &mut Vec<PendingArena>, concrete: EntityId) -> u32 {
    let found = arenas
        .iter()
        .position(|arena| arena.entity == concrete && arena.whole_fetch.is_none());
    read_index(found.unwrap_or_else(|| {
        arenas.push(PendingArena {
            entity: concrete,
            whole_fetch: None,
            listed: Vec::new(),
        });
        arenas.len() - 1
    }))
}

/// The first of `observed`, the objects one logical row was decoded to so
/// far, that is an object of the arena `arena` whose row holds the stored
/// values the row at `fetched` holds.
fn equal(
    model: &DomainModel,
    fetch_rows: &[FetchRows],
    (arenas, observed): (&[PendingArena], &[ObjectLocation]),
    (arena, fetched): (u32, RowLocation),
) -> Result<Option<ObjectLocation>, Error> {
    for &location in observed.iter().filter(|location| location.arena == arena) {
        let held = arenas[arena as usize].listed[location.object as usize];
        if differing(model, fetch_rows, held, fetched)?.is_empty() {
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
    fetch_rows: &[FetchRows],
    left: RowLocation,
    right: RowLocation,
) -> Result<Vec<&'m str>, Error> {
    let rows = |location: RowLocation| &fetch_rows[location.fetch as usize];
    let concrete = |location: RowLocation| rows(location).concrete(location.row as usize).entity;
    let entity = model.entity_by_id(concrete(left));
    let unlike = (concrete(left) != concrete(right)).then_some(WIRE_TYPE_KEY);
    let compared = unlike.map_or(entity.field_count(), |_| 0);
    let value = |location: RowLocation, field| {
        rows(location)
            .stored_value(model, location.row as usize, field)
            .map_err(cell_refusal)
    };
    unlike
        .into_iter()
        .map(Ok)
        .chain(
            (0..compared)
                .map(FieldPosition::new)
                .map(|field| {
                    let same = same_stored(&value(left, field)?, &value(right, field)?);
                    Ok((!same).then(|| entity.field_at(field).name()))
                })
                .filter_map(Result::transpose),
        )
        .collect()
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
