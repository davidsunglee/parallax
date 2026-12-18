//! Merging: the rows one write produces for one object joined where they
//! continue one another, before any of them is given an address.

use crate::document_codec::FieldValue;
use crate::model::{EntityMetadata, FieldPosition};
use crate::row::EntityRow;
use crate::temporal_read::{TemporalInterval, TemporalIntervals, is_endpoint};

/// One row a write produces for its object, complete and stamped: a piece
/// of the predecessor at `reached` among the write's reached predecessors,
/// or, where none and it is no `gap` a replacement opens where nothing is
/// stored, of the pending opening it composes over; and whether it keeps
/// that owned predecessor's address.
#[derive(Debug)]
pub(super) struct Produced {
    pub(super) row: EntityRow,
    pub(super) reached: Option<usize>,
    pub(super) keeps: bool,
    pub(super) gap: bool,
}

impl Produced {
    pub(super) fn valid(&self) -> Option<TemporalInterval> {
        self.row
            .intervals()
            .and_then(TemporalIntervals::valid_interval)
    }
}

/// `produced` as the runs they merge into, in Valid-Time order: two rows
/// are one run where one starts where the other ends, both stand at one
/// Transaction-Time interval, and every field each stores beside its key
/// and endpoints is known and equal, its value objects' undeclared keys
/// included, as are the shared document's own. A Transaction-Time-only
/// object's rows merge with nothing.
pub(super) fn runs(entity: EntityMetadata<'_>, mut produced: Vec<Produced>) -> Vec<Vec<Produced>> {
    if produced.iter().any(|produced| produced.valid().is_none()) {
        return produced
            .into_iter()
            .map(|produced| vec![produced])
            .collect();
    }
    produced.sort_by_key(|produced| produced.valid().map(|valid| valid.start()));
    produced
        .into_iter()
        .fold(Vec::<Vec<Produced>>::new(), |mut runs, next| {
            match runs.last_mut() {
                Some(run) if continues(entity, &run[run.len() - 1], &next) => run.push(next),
                _ => runs.push(vec![next]),
            }
            runs
        })
}

/// Whether `next` continues `previous` as one row.
fn continues(entity: EntityMetadata<'_>, previous: &Produced, next: &Produced) -> bool {
    let tx = |produced: &Produced| produced.row.intervals().map(TemporalIntervals::tx_interval);
    let meets = previous
        .valid()
        .zip(next.valid())
        .is_some_and(|(before, after)| before.meets(after));
    meets
        && tx(previous) == tx(next)
        && previous.row.undeclared() == next.row.undeclared()
        && known(entity, &previous.row).is_some_and(|state| Some(state) == known(entity, &next.row))
}

/// The value `row` stores for each field of `entity` beside its key and
/// endpoints, in field order; none where one is not known until the
/// database writes it, as a field an insertion left to its default.
fn known<'r>(entity: EntityMetadata<'_>, row: &'r EntityRow) -> Option<Vec<&'r FieldValue>> {
    (0..entity.field_count())
        .map(FieldPosition::new)
        .filter(|&field| {
            !entity
                .attribute_at(field)
                .is_some_and(|attribute| attribute.is_primary_key())
                && !is_endpoint(entity, field)
        })
        .map(|field| row.get(field))
        .collect()
}
