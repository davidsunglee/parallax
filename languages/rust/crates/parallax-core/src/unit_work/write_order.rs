//! Write order: what each pending write does that a later write may have to
//! follow, read from the model's declared relationships and unique keys and
//! from the members the write assigns, never from comparing one row's values
//! with another's; where the writes performing and following each action
//! stand in the buffer; and the batches and stages a flush places its
//! writes in.

use std::collections::{BTreeSet, HashMap};

use crate::model::{DomainModel, EntityId, EntityMetadata, MemberPosition, Temporality};
use crate::temporal_write::SegmentEffect;
use crate::value::{EntityRow, FamilyKey, Value};

use super::{PendingWrite, WriteKind};

/// Something a write does that a later write may have to follow. That two
/// writes write one object is the remaining reason, which their family key
/// answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum WriteAction {
    /// A row of the Non-Temporal family this root names was inserted, which
    /// a later write giving a reference to that family a value must follow.
    RowInserted(EntityId),
    /// A reference to a row of the Non-Temporal family this root names may
    /// have been removed, which a later deletion in that family must follow.
    ReferenceRemoved(EntityId),
    /// A value of a declared unique key may have been released, which a
    /// later write that may take one must follow.
    ValueReleased(UniqueKey),
}

/// A unique key other than the primary key, by the entity declaring it and
/// its place among that entity's authored indices.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct UniqueKey {
    declaring: EntityId,
    position: usize,
}

/// The actions one write performs and those it follows: a later write must
/// follow an earlier one when it follows an action the earlier one
/// performs, or when both write one object.
#[derive(Debug, Clone, Default)]
pub(super) struct WriteActions {
    performs: Vec<WriteAction>,
    follows: Vec<WriteAction>,
}

impl WriteActions {
    pub(super) fn follows(&self) -> &[WriteAction] {
        &self.follows
    }

    pub(super) fn performs(&self) -> &[WriteAction] {
        &self.performs
    }

    fn perform(&mut self, action: WriteAction) {
        if !self.performs.contains(&action) {
            self.performs.push(action);
        }
    }

    fn follow(&mut self, action: WriteAction) {
        if !self.follows.contains(&action) {
            self.follows.push(action);
        }
    }
}

/// What each write of one model performs and follows, compiled once for
/// every entity from the model's declared relationships and unique keys.
#[derive(Debug)]
pub(crate) struct WriteOrderRules {
    entities: Box<[EntityOrder]>,
}

impl WriteOrderRules {
    pub(crate) fn of(model: &DomainModel) -> Self {
        Self {
            entities: model.entities().map(EntityOrder::of).collect(),
        }
    }

    /// What `write` performs and follows. A composed write does what each
    /// of its parts does: an insertion and the writes it authorized over
    /// the coverage it opens, and each segment of a temporal composition.
    pub(super) fn actions(&self, write: &PendingWrite) -> WriteActions {
        self.entities[write.key.entity().index()].actions(write)
    }
}

/// What one entity's writes perform and follow: the Non-Temporal family its
/// insertions add to and its deletions remove from, its primary key's
/// members, which every write gives a value and no row states, the
/// references its rows hold to Non-Temporal families, its declared unique
/// keys with their members, and whether each of its writes may take a value
/// of every key, as a Bitemporal write splitting coverage can write a key's
/// value at a new end.
#[derive(Debug)]
struct EntityOrder {
    family: Option<EntityId>,
    key: Vec<MemberPosition>,
    references: Vec<(MemberPosition, EntityId)>,
    unique: Vec<(UniqueKey, Vec<MemberPosition>)>,
    takes_every_key: bool,
}

impl EntityOrder {
    fn of(entity: EntityMetadata<'_>) -> Self {
        Self {
            family: non_temporal_family(entity),
            key: entity.key_members().collect(),
            references: entity
                .references()
                .iter()
                .filter_map(|reference| {
                    non_temporal_family(entity.entity_by_id(reference.target))
                        .map(|family| (reference.member, family))
                })
                .collect(),
            unique: entity
                .secondary_unique_keys()
                .map(|(declaring, position, index)| {
                    let members = index
                        .attributes()
                        .filter_map(|attribute| entity.member_named(attribute.name()))
                        .collect();
                    (
                        UniqueKey {
                            declaring,
                            position,
                        },
                        members,
                    )
                })
                .collect(),
            takes_every_key: entity.temporality() == Temporality::Bitemporal,
        }
    }

    fn orders_nothing(&self) -> bool {
        self.family.is_none() && self.references.is_empty() && self.unique.is_empty()
    }

    fn actions(&self, write: &PendingWrite) -> WriteActions {
        if self.orders_nothing() {
            return WriteActions::default();
        }
        let mut actions = WriteActions::default();
        if write.kind == WriteKind::Insert {
            self.inserted(&write.row, &mut actions);
        }
        match (&write.temporal, write.kind) {
            (Some(change), _) => change.transform.effects().for_each(|effect| match effect {
                SegmentEffect::Assign(row) => self.changed(Some((row, false)), &mut actions),
                SegmentEffect::Replace(row) => self.changed(Some((row, true)), &mut actions),
                SegmentEffect::Destroy => self.changed(None, &mut actions),
            }),
            (None, WriteKind::Insert) => {}
            (None, WriteKind::Update) => self.changed(Some((&write.row, false)), &mut actions),
            (None, WriteKind::Delete) => self.changed(None, &mut actions),
        }
        if self.takes_every_key {
            self.unique
                .iter()
                .for_each(|(key, _)| actions.follow(WriteAction::ValueReleased(*key)));
        }
        actions
    }

    /// An insertion of `row`: it inserts a row of its family, follows the
    /// insertion of each row it references, and takes the value of each
    /// unique key it gives no null member.
    fn inserted(&self, row: &EntityRow, actions: &mut WriteActions) {
        if let Some(family) = self.family {
            actions.perform(WriteAction::RowInserted(family));
        }
        self.references
            .iter()
            .filter(|(member, _)| self.holds_value(row, *member))
            .for_each(|(_, target)| actions.follow(WriteAction::RowInserted(*target)));
        self.unique
            .iter()
            .filter(|(_, members)| members.iter().all(|member| self.holds_value(row, *member)))
            .for_each(|(key, _)| actions.follow(WriteAction::ValueReleased(*key)));
    }

    /// A write of existing state: a destruction where nothing is
    /// `assigned`, otherwise an assignment of the members its row states,
    /// or of every member where it replaces.
    ///
    /// A destruction removes every reference its entity declares and
    /// releases every unique value, and deleting a row of a Non-Temporal
    /// family follows every removal of a reference to that family. An
    /// assignment removes each reference it assigns, follows the insertion
    /// of each row it gives one a value, releases each unique key it assigns
    /// a member of, and takes the key's value where it assigns no member of
    /// it null.
    fn changed(&self, assigned: Option<(&EntityRow, bool)>, actions: &mut WriteActions) {
        let Some((row, replaces)) = assigned else {
            self.references
                .iter()
                .for_each(|(_, target)| actions.perform(WriteAction::ReferenceRemoved(*target)));
            self.unique
                .iter()
                .for_each(|(key, _)| actions.perform(WriteAction::ValueReleased(*key)));
            if let Some(family) = self.family {
                actions.follow(WriteAction::ReferenceRemoved(family));
            }
            return;
        };
        let assigns = |member: MemberPosition| replaces || row.members().contains(member);
        self.references
            .iter()
            .filter(|(member, _)| assigns(*member))
            .for_each(|(member, target)| {
                actions.perform(WriteAction::ReferenceRemoved(*target));
                if self.holds_value(row, *member) {
                    actions.follow(WriteAction::RowInserted(*target));
                }
            });
        self.unique.iter().for_each(|(key, members)| {
            let mut assigned = members.iter().filter(|member| assigns(**member)).peekable();
            if assigned.peek().is_some() {
                actions.perform(WriteAction::ValueReleased(*key));
                if assigned.all(|member| self.holds_value(row, *member)) {
                    actions.follow(WriteAction::ValueReleased(*key));
                }
            }
        });
    }

    /// Whether a write of `row` gives `member` a value: a member of the
    /// primary key always has one, and any other the row does not state,
    /// as a replacement leaves one, is null.
    fn holds_value(&self, row: &EntityRow, member: MemberPosition) -> bool {
        self.key.contains(&member)
            || row
                .get(member)
                .is_some_and(|value| !matches!(value, Value::Null))
    }
}

/// The root of `entity`'s family where the family is Non-Temporal: a
/// temporal one's references and removals are not ordered, since its
/// object key alone identifies no row a foreign key could name.
fn non_temporal_family(entity: EntityMetadata<'_>) -> Option<EntityId> {
    (entity.temporality() == Temporality::Nontemporal).then(|| entity.family_root().id())
}

/// Where the writes that perform and follow each action stand, by
/// ascending position: a buffer slot, kept current as slots are pushed,
/// rewritten and vacated.
#[derive(Debug, Default)]
pub(super) struct WritePositions {
    performers: HashMap<WriteAction, BTreeSet<usize>>,
    followers: HashMap<WriteAction, BTreeSet<usize>>,
}

impl WritePositions {
    pub(super) fn add(&mut self, position: usize, actions: &WriteActions) {
        let add = |index: &mut HashMap<WriteAction, BTreeSet<usize>>, held: &[WriteAction]| {
            for action in held {
                index.entry(*action).or_default().insert(position);
            }
        };
        add(&mut self.performers, &actions.performs);
        add(&mut self.followers, &actions.follows);
    }

    pub(super) fn remove(&mut self, position: usize, actions: &WriteActions) {
        let remove = |index: &mut HashMap<WriteAction, BTreeSet<usize>>, held: &[WriteAction]| {
            for action in held {
                let emptied = index.get_mut(action).is_some_and(|positions| {
                    positions.remove(&position);
                    positions.is_empty()
                });
                if emptied {
                    index.remove(action);
                }
            }
        };
        remove(&mut self.performers, &actions.performs);
        remove(&mut self.followers, &actions.follows);
    }

    /// The latest position performing any of `actions`.
    pub(super) fn last_performer(&self, actions: &[WriteAction]) -> Option<usize> {
        latest(&self.performers, actions)
    }

    /// The latest position following any of `actions`.
    pub(super) fn last_follower(&self, actions: &[WriteAction]) -> Option<usize> {
        latest(&self.followers, actions)
    }
}

fn latest(index: &HashMap<WriteAction, BTreeSet<usize>>, actions: &[WriteAction]) -> Option<usize> {
    actions
        .iter()
        .filter_map(|action| index.get(action).and_then(|positions| positions.last()))
        .max()
        .copied()
}

/// Writes of one entity and kind that run together, in authored order,
/// writing each object, by its family's key, at most once.
#[derive(Debug)]
pub(super) struct WriteBatch<W> {
    pub(super) writes: Vec<W>,
}

/// Consecutive batches of one flush that write each object at most once, so
/// they settle together once every earlier stage completed.
#[derive(Debug)]
pub(super) struct FlushStage<W> {
    pub(super) batches: Vec<WriteBatch<W>>,
}

impl<W> FlushStage<W> {
    pub(super) fn map<V>(self, mut each: impl FnMut(W) -> V) -> FlushStage<V> {
        FlushStage {
            batches: self
                .batches
                .into_iter()
                .map(|batch| WriteBatch {
                    writes: batch.writes.into_iter().map(&mut each).collect(),
                })
                .collect(),
        }
    }

    pub(super) fn writes(&self) -> impl Iterator<Item = &W> {
        self.batches.iter().flat_map(|batch| &batch.writes)
    }

    pub(super) fn writes_mut(&mut self) -> impl Iterator<Item = &mut W> {
        self.batches.iter_mut().flat_map(|batch| &mut batch.writes)
    }
}

/// What placement reads of one write: its concrete entity and kind, the
/// object it writes by its family's key, and its actions.
pub(super) struct Placing {
    pub(super) entity: EntityId,
    pub(super) kind: WriteKind,
    pub(super) family: FamilyKey,
    pub(super) actions: WriteActions,
}

/// `writes`, in authored order, placed in batches and cut into stages.
///
/// A write joins the earliest batch of its entity and kind that runs no
/// earlier than the last batch performing an action it follows or writing
/// its object, and does not already write its object; with none, it opens a
/// batch at the end. An object's batches ascend in authored order, so once
/// the floor reaches the object's own last batch, that batch is the only
/// one at or after it that can hold the object. A stage ends before the
/// batch that would write an object again.
pub(super) fn placed<W>(writes: impl IntoIterator<Item = (W, Placing)>) -> Vec<FlushStage<W>> {
    let mut batches: Vec<(Vec<W>, Option<usize>)> = Vec::new();
    let mut of_kind: HashMap<(EntityId, WriteKind), Vec<usize>> = HashMap::new();
    let mut last_of_object: HashMap<FamilyKey, usize> = HashMap::new();
    let mut performed: HashMap<WriteAction, usize> = HashMap::new();
    for (write, placing) in writes {
        let own = last_of_object.get(&placing.family).copied();
        let floor = placing
            .actions
            .follows
            .iter()
            .filter_map(|action| performed.get(action).copied())
            .chain(own)
            .max();
        let candidates = of_kind.entry((placing.entity, placing.kind)).or_default();
        let found = floor.map_or(0, |floor| {
            candidates.partition_point(|&position| position < floor)
        });
        let found = found + usize::from(own.is_some() && candidates.get(found) == own.as_ref());
        let position = candidates.get(found).copied().unwrap_or_else(|| {
            candidates.push(batches.len());
            batches.push((Vec::new(), None));
            batches.len() - 1
        });
        let (held, prior) = &mut batches[position];
        held.push(write);
        *prior = (*prior).max(own);
        last_of_object.insert(placing.family, position);
        placing.actions.performs.iter().for_each(|action| {
            let latest = performed.entry(*action).or_insert(position);
            *latest = (*latest).max(position);
        });
    }
    let (stages, last) = batches.into_iter().enumerate().fold(
        (Vec::new(), Vec::<WriteBatch<W>>::new()),
        |(mut stages, mut held), (position, (writes, prior))| {
            let start = position - held.len();
            if prior.is_some_and(|prior| prior >= start) {
                stages.push(FlushStage {
                    batches: std::mem::take(&mut held),
                });
            }
            held.push(WriteBatch { writes });
            (stages, held)
        },
    );
    stages
        .into_iter()
        .chain((!last.is_empty()).then_some(FlushStage { batches: last }))
        .collect()
}
