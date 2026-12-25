//! Object arenas: one concrete entity's objects as one representation
//! decoded them, erased so that one graph holds every representation's,
//! and the partial arena of rows some of which did not decode.

use std::any::{Any, TypeId};
use std::borrow::Cow;

use parallax_core::{EntityId, EntityMetadata, EntityRow, Error, FetchedConcreteRows};

use super::Representation;

/// One concrete entity's objects a read published, each decoded once,
/// whatever tree positions hold entries for it, as one representation
/// decoded them. Public only so that the representation's hidden items can
/// name it; the module is private.
pub struct AnyObjectArena {
    pub(super) entity: EntityId,
    pub(super) objects: Box<dyn UntypedArena>,
}

/// An arena's objects, whatever representation decoded them.
pub(super) trait UntypedArena: Any + Send + Sync {
    /// The canonical Wire row of the object at `object`.
    fn wire(&self, object: u32, entity: EntityMetadata<'_>) -> EntityRow;

    /// The object at `object` as the type `row` reads it, and its
    /// framework-owned values.
    fn object_as(&self, object: u32, row: TypeId) -> Option<(&dyn Any, &dyn Any)>;

    /// A row holding what a write through the object at `object` carries.
    fn source(&self, object: u32, entity: EntityMetadata<'_>) -> Cow<'_, EntityRow>;

    /// The arena holding `row`, a complete row of `entity`, alone, as the
    /// arena's representation holds an object of it.
    fn holding(&self, entity: EntityMetadata<'_>, row: EntityRow) -> Result<AnyObjectArena, Error>;

    /// Whether every object reads as the type `row`. Its objects are of one
    /// concrete, so the first answers for all.
    fn reads_as(&self, row: TypeId) -> bool;
}

pub(super) struct ObjectArena<R: Representation>(Vec<R::SnapshotObject>);

impl<R: Representation> UntypedArena for ObjectArena<R> {
    fn wire(&self, object: u32, entity: EntityMetadata<'_>) -> EntityRow {
        R::wire(&self.0[object as usize], entity)
    }

    fn object_as(&self, object: u32, row: TypeId) -> Option<(&dyn Any, &dyn Any)> {
        R::object_as(&self.0[object as usize], row)
    }

    fn source(&self, object: u32, entity: EntityMetadata<'_>) -> Cow<'_, EntityRow> {
        R::source(&self.0[object as usize], entity)
    }

    fn holding(&self, entity: EntityMetadata<'_>, row: EntityRow) -> Result<AnyObjectArena, Error> {
        AnyObjectArena::holding::<R>(entity, row)
    }

    fn reads_as(&self, row: TypeId) -> bool {
        self.0
            .first()
            .is_none_or(|object| R::object_as(object, row).is_some())
    }
}

/// An arena some of whose rows did not decode, which holds no object for
/// one. No root a read delivers reaches such a row.
struct PartialObjectArena<R: Representation>(Vec<Option<R::SnapshotObject>>);

impl<R: Representation> PartialObjectArena<R> {
    fn object(&self, object: u32) -> &R::SnapshotObject {
        let held = self.0[object as usize].as_ref();
        held.unwrap_or_else(|| unreachable!("no delivered root reaches a row that did not decode"))
    }
}

impl<R: Representation> UntypedArena for PartialObjectArena<R> {
    fn wire(&self, object: u32, entity: EntityMetadata<'_>) -> EntityRow {
        R::wire(self.object(object), entity)
    }

    fn object_as(&self, object: u32, row: TypeId) -> Option<(&dyn Any, &dyn Any)> {
        R::object_as(self.object(object), row)
    }

    fn source(&self, object: u32, entity: EntityMetadata<'_>) -> Cow<'_, EntityRow> {
        R::source(self.object(object), entity)
    }

    fn holding(&self, entity: EntityMetadata<'_>, row: EntityRow) -> Result<AnyObjectArena, Error> {
        AnyObjectArena::holding::<R>(entity, row)
    }

    fn reads_as(&self, row: TypeId) -> bool {
        let first = self.0.iter().flatten().next();
        first.is_none_or(|object| R::object_as(object, row).is_some())
    }
}

/// The arena of an object for each row of one concrete's rows that
/// decodes, and each other row's index among them and failure. Public only
/// so that the representation's hidden items can name it; the module is
/// private.
pub struct PartialArena {
    pub(super) arena: AnyObjectArena,
    pub(super) undecoded: Vec<(u32, Error)>,
}

impl PartialArena {
    /// The arena of each row of `rows` that decodes as `R`, by the decoder
    /// a whole arena's rows are decoded by.
    fn decoded<R: Representation>(rows: FetchedConcreteRows<'_>) -> Self {
        let decoded: Vec<Result<R::SnapshotObject, Error>> = rows.rows().map(R::decode).collect();
        let undecoded = decoded
            .iter()
            .enumerate()
            .filter_map(|(object, decoded)| {
                let error = decoded.as_ref().err()?;
                Some((u32::try_from(object).unwrap_or(u32::MAX), error.clone()))
            })
            .collect();
        let objects = decoded.into_iter().map(Result::ok).collect();
        Self {
            arena: AnyObjectArena {
                entity: rows.entity(),
                objects: Box::new(PartialObjectArena::<R>(objects)),
            },
            undecoded,
        }
    }
}

impl AnyObjectArena {
    /// The arena of an object for each row `rows` holds, each decoded as
    /// `R`; where a row does not decode, the arena of each row that does,
    /// its rows decoded again so that the whole arena's pays nothing for
    /// them.
    pub(crate) fn decoded<R: Representation>(
        rows: FetchedConcreteRows<'_>,
    ) -> Result<Self, PartialArena> {
        rows.rows()
            .map(R::decode)
            .collect::<Result<_, _>>()
            .map(|objects| Self::of::<R>(rows.entity(), objects))
            .map_err(|_| PartialArena::decoded::<R>(rows))
    }

    /// The arena of the one object `R` holds for `row`, a complete row of
    /// `entity`.
    fn holding<R: Representation>(
        entity: EntityMetadata<'_>,
        row: EntityRow,
    ) -> Result<Self, Error> {
        R::held(entity, row).map(|object| Self::of::<R>(entity.id(), vec![object]))
    }

    pub(super) fn of<R: Representation>(entity: EntityId, objects: Vec<R::SnapshotObject>) -> Self {
        Self {
            entity,
            objects: Box::new(ObjectArena::<R>(objects)),
        }
    }
}
