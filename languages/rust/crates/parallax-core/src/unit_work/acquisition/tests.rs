use super::{Acquiring, AcquisitionSpan, DeferredWrite, PARTS_PER_READ, WRITES_PER_SPAN};
use crate::error::ErrorKind;
use crate::form_model;
use crate::model::{
    AttributeDeclaration, DomainModel, EntityDeclaration, EntityIdentity, MemberPosition,
    PrimaryKeyGeneration, Temporality,
};
use crate::neutral_type::NeutralType;
use crate::planned_step::{Derivation, ObjectStateKey, Shortfall, StepKind, WriteEffects};
use crate::provenance::AttemptId;
use crate::provenance::Stamp;
use crate::temporal_read::{
    CoverageReadKey, CoverageTerm, TemporalBound, TemporalInterval, TemporalIntervals,
};
use crate::temporal_write::{CoverageTransform, SegmentEffect};
use crate::unit_work::ownership::WriteOwnership;
use crate::unit_work::{Anchor, Condition, Retained, UnitOfWork};
use crate::value::{EntityRow, ObjectKey, Value};
use crate::value_types::Timestamp;

const PRICE: EntityIdentity = EntityIdentity::new(None, "Price");
const RATE: EntityIdentity = EntityIdentity::new(None, "Rate");

fn model() -> DomainModel {
    let entity = |identity, table| {
        EntityDeclaration::new(identity)
            .table(Some(table))
            .temporality(Some(Temporality::Bitemporal))
            .attributes([AttributeDeclaration::new("id", NeutralType::Int64, None)
                .primary_key(Some(PrimaryKeyGeneration::ApplicationAssigned))])
    };
    form_model(vec![entity(PRICE, "price"), entity(RATE, "rate")]).unwrap()
}

/// The start of day `day` of 2024.
fn day(day: u32) -> Timestamp {
    let first = "2024-01-01T00:00:00Z".parse::<Timestamp>().unwrap();
    Timestamp::from_unix_microseconds(first.unix_microseconds() + i64::from(day) * 86_400_000_000)
        .unwrap()
}

/// `[from, until)` in days of 2024; an open end where `until` is none.
fn days(from: u32, until: Option<u32>) -> TemporalInterval {
    TemporalInterval::new(
        day(from),
        until.map_or(TemporalBound::Infinity, |until| {
            TemporalBound::At(day(until))
        }),
    )
}

fn key(model: &DomainModel, entity: &EntityIdentity, id: i64) -> ObjectKey {
    ObjectKey::read(model.entity(entity).unwrap(), |_| {
        Ok::<_, ()>(Value::Int64(id))
    })
    .unwrap()
}

/// A deferred amendment of `key` missing `windows`, gated where `locked`
/// is false.
fn deferred(key: ObjectKey, windows: Vec<TemporalInterval>, locked: bool) -> DeferredWrite {
    DeferredWrite {
        transform: CoverageTransform::over(Some(days(1, None)), SegmentEffect::Destroy),
        gate: (!locked).then_some(MemberPosition::new(0)),
        held: Vec::new(),
        conditions: Vec::new(),
        retained: Vec::new(),
        stated: None,
        anchor: None,
        opening: None,
        alone: false,
        uncovered: Some(CoverageTerm {
            key: key.clone(),
            windows: Some(windows),
        }),
        key,
    }
}

/// A current milestone of `entity`'s object `id` over `valid`.
fn milestone(
    model: &DomainModel,
    entity: &EntityIdentity,
    id: i64,
    valid: TemporalInterval,
) -> EntityRow {
    let entity = model.entity(entity).unwrap();
    entity
        .key_members()
        .map(|member| (member, Value::Int64(id)))
        .collect::<EntityRow>()
        .with_intervals(Some(TemporalIntervals::new(days(1, None), Some(valid))))
}

fn same_object(left: &ObjectKey, right: &ObjectKey) -> bool {
    left == right
}

/// Each span's read key and the ids of its writes' objects.
fn formed(run: Vec<DeferredWrite>) -> Vec<(CoverageReadKey, Vec<i64>)> {
    AcquisitionSpan::formed(run, &same_object)
        .map(|span| {
            let ids = span
                .writes
                .iter()
                .map(|write| match write.key.values() {
                    [Value::Int64(id)] => *id,
                    _ => unreachable!(),
                })
                .collect();
            (span.read, ids)
        })
        .collect()
}

#[test]
fn a_span_ends_at_its_bound_another_entity_another_lock_decision_or_an_object_it_holds() {
    let model = model();
    let price = |id| deferred(key(&model, &PRICE, id), vec![days(2, None)], true);
    let bounded = formed(
        (0..=i64::try_from(WRITES_PER_SPAN).unwrap())
            .map(price)
            .collect(),
    );
    assert_eq!(
        bounded.iter().map(|(_, ids)| ids.len()).collect::<Vec<_>>(),
        [WRITES_PER_SPAN, 1]
    );
    let read = |entity: &EntityIdentity, locked| CoverageReadKey {
        entity: model.entity(entity).unwrap().id(),
        locked,
    };
    let cut = formed(vec![
        price(1),
        price(2),
        deferred(key(&model, &RATE, 3), vec![days(2, None)], true),
        price(4),
        deferred(key(&model, &PRICE, 5), vec![days(2, None)], false),
        price(6),
        price(6),
    ]);
    assert_eq!(
        cut,
        [
            (read(&PRICE, true), vec![1, 2]),
            (read(&RATE, true), vec![3]),
            (read(&PRICE, true), vec![4]),
            (read(&PRICE, false), vec![5]),
            (read(&PRICE, true), vec![6]),
            (read(&PRICE, true), vec![6]),
        ]
    );
}

/// Each read's terms, as each object's id and how many windows it names.
fn reads(acquiring: &mut Acquiring) -> Vec<Vec<(i64, usize)>> {
    std::iter::from_fn(|| acquiring.next_read())
        .map(|(_, terms)| {
            terms
                .iter()
                .map(|term| match term.key.values() {
                    [Value::Int64(id)] => (*id, term.windows.as_ref().map_or(1, Vec::len)),
                    _ => unreachable!(),
                })
                .collect()
        })
        .collect()
}

#[test]
fn parts_pack_in_write_order_and_an_object_s_windows_continue_in_the_next_read() {
    let model = model();
    let windows = |count: u32| {
        (0..count)
            .map(|index| days(2 * index + 1, Some(2 * index + 2)))
            .collect()
    };
    let span = AcquisitionSpan {
        read: CoverageReadKey {
            entity: model.entity(&PRICE).unwrap().id(),
            locked: true,
        },
        writes: vec![
            deferred(key(&model, &PRICE, 1), windows(10), true),
            deferred(key(&model, &PRICE, 2), windows(60), true),
            deferred(key(&model, &PRICE, 3), windows(2), true),
        ],
    };
    let mut acquiring = span.begin(&WriteOwnership::default());
    assert_eq!(
        acquiring
            .waiting
            .iter()
            .map(|waiting| waiting.after)
            .collect::<Vec<_>>(),
        [1, 2, 2],
        "a write waits for the read holding its last part"
    );
    assert_eq!(
        reads(&mut acquiring),
        [
            vec![(1, 10), (2, PARTS_PER_READ - 10)],
            vec![(2, 6), (3, 2)]
        ]
    );
}

#[test]
fn a_read_s_rows_go_to_the_object_their_own_key_names_once_and_ready_writes_lead() {
    let model = model();
    let entity = model.entity(&PRICE).unwrap();
    let span = AcquisitionSpan {
        read: CoverageReadKey {
            entity: entity.id(),
            locked: true,
        },
        writes: vec![
            deferred(key(&model, &PRICE, 1), vec![days(2, Some(3))], true),
            deferred(
                key(&model, &PRICE, 2),
                (0..u32::try_from(PARTS_PER_READ).unwrap())
                    .map(|index| days(2 * index + 1, Some(2 * index + 2)))
                    .collect(),
                true,
            ),
            deferred(key(&model, &PRICE, 3), vec![days(2, None)], true),
        ],
    };
    let mut acquiring = span.begin(&WriteOwnership::default());
    assert!(
        acquiring.ready().is_empty(),
        "nothing is ready before its read"
    );
    acquiring.next_read();
    let shared = milestone(&model, &PRICE, 2, days(1, None));
    acquiring.received(
        entity,
        vec![shared.clone(), milestone(&model, &PRICE, 1, days(1, None))],
    );
    let ready = acquiring.ready();
    assert_eq!(
        ready
            .iter()
            .map(|waiting| waiting.acquired.len())
            .collect::<Vec<_>>(),
        [1],
        "only the first write has every part read; the second waits for the next read"
    );
    acquiring.next_read();
    acquiring.received(entity, vec![shared]);
    let ready = acquiring.ready();
    assert_eq!(
        ready
            .iter()
            .map(|waiting| waiting.acquired.len())
            .collect::<Vec<_>>(),
        [1, 0],
        "a milestone two reads return is acquired once, and an empty answer counts as read"
    );
    assert!(acquiring.next_read().is_none());
}

#[test]
fn a_ready_prefix_binds_every_write_before_any_runs_and_stops_at_its_first_refusal() {
    let model = model();
    let entity = model.entity(&PRICE).unwrap();
    let anchored = |id, start| DeferredWrite {
        anchor: Some(Anchor::At(day(start))),
        ..deferred(key(&model, &PRICE, id), vec![days(start, None)], true)
    };
    let span = AcquisitionSpan {
        read: CoverageReadKey {
            entity: entity.id(),
            locked: true,
        },
        writes: vec![anchored(1, 2), anchored(2, 2), anchored(3, 2)],
    };
    let mut acquiring = span.begin(&WriteOwnership::default());
    acquiring.next_read();
    acquiring.received(
        entity,
        vec![
            milestone(&model, &PRICE, 1, days(1, None)),
            milestone(&model, &PRICE, 3, days(1, None)),
        ],
    );
    let unit = UnitOfWork::new(AttemptId::next());
    let refused = unit.bound(&model, &mut acquiring, &|| day(40)).unwrap_err();
    assert_eq!(
        (
            refused.code(),
            refused
                .as_write_effect()
                .map(|effect| (effect.expected_rows(), effect.affected_rows()))
        ),
        ("missing-target", Some((1, 0))),
        "the second write's anchor is uncovered, so the group holding the first runs nothing"
    );
}

/// A milestone of `entity`'s object `id` over `valid`, current in
/// Transaction Time from `known`.
fn known_from(
    model: &DomainModel,
    entity: &EntityIdentity,
    id: i64,
    valid: TemporalInterval,
    known: u32,
) -> EntityRow {
    milestone(model, entity, id, valid)
        .with_intervals(Some(TemporalIntervals::new(days(known, None), Some(valid))))
}

#[test]
fn a_span_reuses_each_still_current_starting_row_and_reads_what_a_changed_one_held() {
    let model = model();
    let key = key(&model, &PRICE, 1);
    let changed = milestone(&model, &PRICE, 1, days(1, Some(10)));
    let current = milestone(&model, &PRICE, 1, days(10, None));
    let read = Stamp::now();
    let mut ownership = WriteOwnership::default();
    ownership.complete([&WriteEffects::temporal(
        Vec::new(),
        Vec::new(),
        vec![Derivation::new(
            ObjectStateKey::milestone(key.clone(), changed.intervals().unwrap()),
            Vec::new(),
        )],
    )]);
    let retained = [changed, current.clone()]
        .into_iter()
        .map(|row| Retained { row, read })
        .collect();
    let span = AcquisitionSpan {
        read: CoverageReadKey {
            entity: model.entity(&PRICE).unwrap().id(),
            locked: true,
        },
        writes: vec![DeferredWrite {
            retained,
            ..deferred(key.clone(), vec![days(1, None)], true)
        }],
    };
    let mut acquiring = span.begin(&ownership);
    assert_eq!(acquiring.waiting[0].acquired, [current]);
    assert_eq!(
        acquiring.next_read().map(|(_, terms)| terms),
        Some(vec![CoverageTerm {
            key,
            windows: Some(vec![days(1, Some(10))]),
        }]),
        "only what the changed row held is read"
    );
}

#[test]
fn a_span_whose_starting_rows_cover_every_window_reads_nothing() {
    let model = model();
    let key = key(&model, &PRICE, 1);
    let span = AcquisitionSpan {
        read: CoverageReadKey {
            entity: model.entity(&PRICE).unwrap().id(),
            locked: true,
        },
        writes: vec![DeferredWrite {
            retained: vec![Retained {
                row: milestone(&model, &PRICE, 1, days(1, None)),
                read: Stamp::now(),
            }],
            ..deferred(key, vec![days(2, None)], true)
        }],
    };
    let mut acquiring = span.begin(&WriteOwnership::default());
    assert_eq!(acquiring.ready().len(), 1, "the write is ready at once");
    assert!(acquiring.next_read().is_none());
}

/// A deferred termination of price 1 whose callers state each of
/// `conditions`, a window's start and a Transaction-Time start in days,
/// gated where `locked` is false.
fn conditioned(model: &DomainModel, conditions: &[(u32, u32)], locked: bool) -> DeferredWrite {
    DeferredWrite {
        conditions: conditions
            .iter()
            .map(|&(from, start)| Condition {
                window: Some(days(from, None)),
                start: day(start),
            })
            .collect(),
        ..deferred(key(model, &PRICE, 1), vec![days(2, None)], locked)
    }
}

#[test]
fn one_starting_milestone_holding_several_stated_starts_is_closed_once_as_their_precondition() {
    let model = model();
    let entity = model.entity(&PRICE).unwrap();
    let stored = [
        known_from(&model, &PRICE, 1, days(20, None), 1),
        known_from(&model, &PRICE, 1, days(1, Some(20)), 1),
    ];
    let shortfalls = |locked| {
        let (steps, _) = conditioned(&model, &[(2, 1), (6, 1)], locked)
            .bind(entity, &stored, &WriteOwnership::default(), &|| day(40))
            .unwrap()
            .into_parts();
        steps
            .iter()
            .map(|step| (step.kind(), step.on_shortfall()))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        shortfalls(false),
        [
            (StepKind::Close, Shortfall::FailedPrecondition),
            (StepKind::Close, Shortfall::OptimisticLockConflict),
        ],
        "the starting milestone closes first, under its caller's precondition, and a later \
         one under its own gate"
    );
    assert_eq!(
        shortfalls(true),
        [
            (StepKind::Close, Shortfall::StaleWrite),
            (StepKind::Close, Shortfall::StaleWrite),
        ]
    );
}

#[test]
fn a_stated_start_no_current_milestone_stands_at_fails_its_caller_s_precondition_before_any_step() {
    let model = model();
    let entity = model.entity(&PRICE).unwrap();
    let stored = || [known_from(&model, &PRICE, 1, days(1, Some(20)), 1)];
    let refusal = |conditions: &[(u32, u32)]| {
        let refused = conditioned(&model, conditions, false)
            .bind(entity, &stored(), &WriteOwnership::default(), &|| day(40))
            .unwrap_err();
        (refused.kind(), refused.code(), refused.to_string())
    };
    let (kind, code, revised) = refusal(&[(2, 1), (6, 3)]);
    assert_eq!(
        (kind, code),
        (ErrorKind::Precondition, "write-precondition-failed")
    );
    assert!(revised.contains("in Transaction Time"), "{revised}");
    let (kind, _, missing) = refusal(&[(25, 1)]);
    assert_eq!(kind, ErrorKind::Precondition);
    assert!(
        missing.contains("no current milestone holding"),
        "{missing}"
    );
}

#[test]
fn under_locking_two_current_milestones_holding_one_stated_start_are_cardinality_corruption() {
    let model = model();
    let entity = model.entity(&PRICE).unwrap();
    let overlapping = [
        known_from(&model, &PRICE, 1, days(1, None), 1),
        known_from(&model, &PRICE, 1, days(2, Some(5)), 1),
    ];
    let refused = conditioned(&model, &[(3, 1)], true)
        .bind(entity, &overlapping, &WriteOwnership::default(), &|| {
            day(40)
        })
        .unwrap_err();
    assert_eq!(
        (refused.kind(), refused.code()),
        (ErrorKind::Internal, "cardinality-corruption")
    );
}
