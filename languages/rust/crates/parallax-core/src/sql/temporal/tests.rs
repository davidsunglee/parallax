use std::num::NonZeroUsize;

use crate::database_binding::{Binding, Location, resolve};
use crate::dialect::Dialect;
use crate::form_model;
use crate::model::{
    AttributeDeclaration, DomainModel, EntityDeclaration, EntityIdentity, PrimaryKeyGeneration,
    Temporality,
};
use crate::model::{NullPlacement, SortDirection};
use crate::neutral_type::NeutralType;
use crate::object_query::{ObjectQuery, SortKey, TemporalSelection, TemporalSelections};
use crate::port::{Bind, NativeCell};
use crate::predicate::{Comparison, Operand, Path, Predicate};
use crate::read_planning::{Continuation, ReadPlan};
use crate::sql::{ReadInputs, ReadLock, StatementCache, StatementShape};
use crate::temporal_read::TemporalBound;
use crate::value::{StoredValue, Value};
use crate::value_types::Timestamp;

const BALANCE: EntityIdentity = EntityIdentity::new(None, "Balance");
const PRICE: EntityIdentity = EntityIdentity::new(None, "Price");

fn model() -> DomainModel {
    let entity = |identity, table, temporality| {
        EntityDeclaration::new(identity)
            .table(Some(table))
            .temporality(Some(temporality))
            .attributes([
                AttributeDeclaration::new("id", NeutralType::Int64, None)
                    .primary_key(Some(PrimaryKeyGeneration::ApplicationAssigned)),
                AttributeDeclaration::new("label", NeutralType::String, None),
            ])
    };
    form_model(vec![
        entity(BALANCE, "balance", Temporality::TransactionTime),
        entity(PRICE, "price", Temporality::Bitemporal),
    ])
    .unwrap()
}

fn instant(spelled: &str) -> Timestamp {
    spelled.parse().unwrap()
}

fn at(spelled: &str) -> TemporalSelection<Operand> {
    TemporalSelection::AsOf(Operand::Managed(Value::Timestamp(instant(spelled))))
}

fn query(
    predicate: Predicate,
    valid: Option<TemporalSelection<Operand>>,
    tx: TemporalSelection<Operand>,
) -> ObjectQuery {
    ObjectQuery {
        temporal: TemporalSelections {
            valid,
            tx: Some(tx),
        },
        ..ObjectQuery::filtered(predicate)
    }
}

fn label_is(label: &str) -> Predicate {
    Predicate::Compare {
        operator: Comparison::Eq,
        subject: Path::member("label"),
        operand: Operand::Managed(Value::String(label.into())),
    }
}

fn planned(model: &DomainModel, entity: &EntityIdentity, query: ObjectQuery) -> ReadPlan {
    ReadPlan::new(model.entity(entity).unwrap(), query).unwrap()
}

/// The statement text `plan` renders under `lock`, and what it binds.
fn rendered(model: &DomainModel, plan: &ReadPlan, lock: ReadLock) -> (String, Vec<Bind>) {
    rendered_as(model, plan, &StatementShape::read(plan, lock))
}

/// The statement text `shape` renders, and what it binds for `plan`.
fn rendered_as(
    model: &DomainModel,
    plan: &ReadPlan,
    shape: &StatementShape,
) -> (String, Vec<Bind>) {
    let binding = Binding::new(
        &Dialect::POSTGRES,
        "schema",
        Some(Location::new(vec!["px".to_owned()])),
        [],
        [],
        [],
    );
    let resolved = resolve(&binding, model).unwrap();
    let template = StatementCache::new(NonZeroUsize::MIN).template(shape, model, &resolved);
    let inputs = ReadInputs {
        plan,
        parent_keys: &[],
    };
    (
        template.sql().to_string(),
        super::super::binds(template.read_placeholders(), &inputs),
    )
}

fn timestamp(spelled: &str) -> Bind {
    Bind::Scalar(Value::Timestamp(instant(spelled)))
}

#[test]
fn a_latest_selection_compares_the_end_with_the_open_end_after_the_user_predicate() {
    let model = model();
    let plan = planned(
        &model,
        &BALANCE,
        query(label_is("A"), None, TemporalSelection::Latest),
    );
    assert_eq!(
        rendered(&model, &plan, ReadLock::None),
        (
            "select t0.id, t0.label, t0.in_z, t0.out_z from px.balance t0 \
             where t0.label = ? and t0.out_z = ?"
                .to_owned(),
            vec![
                Bind::Scalar(Value::String("A".into())),
                Bind::TemporalBound(TemporalBound::Infinity),
            ]
        )
    );
}

#[test]
fn a_point_selection_holds_its_instant_in_a_half_open_interval_valid_time_first() {
    let model = model();
    let plan = planned(
        &model,
        &PRICE,
        query(
            Predicate::Constant(true),
            Some(at("2024-03-01T00:00:00Z")),
            TemporalSelection::Latest,
        ),
    );
    assert_eq!(
        rendered(&model, &plan, ReadLock::None),
        (
            "select t0.id, t0.label, t0.from_z, t0.thru_z, t0.in_z, t0.out_z from px.price t0 \
             where t0.from_z <= ? and t0.thru_z > ? and t0.out_z = ?"
                .to_owned(),
            vec![
                timestamp("2024-03-01T00:00:00Z"),
                timestamp("2024-03-01T00:00:00Z"),
                Bind::TemporalBound(TemporalBound::Infinity),
            ]
        )
    );
}

#[test]
fn a_history_leaves_its_dimension_unconditioned_and_orders_by_key_then_every_start() {
    let model = model();
    let plan = planned(
        &model,
        &PRICE,
        query(
            Predicate::Constant(true),
            Some(at("2024-03-01T00:00:00Z")),
            TemporalSelection::History,
        ),
    );
    assert_eq!(
        rendered(&model, &plan, ReadLock::None),
        (
            "select t0.id, t0.label, t0.from_z, t0.thru_z, t0.in_z, t0.out_z from px.price t0 \
             where t0.from_z <= ? and t0.thru_z > ? \
             order by t0.id asc, t0.from_z asc, t0.in_z asc"
                .to_owned(),
            vec![
                timestamp("2024-03-01T00:00:00Z"),
                timestamp("2024-03-01T00:00:00Z"),
            ]
        ),
        "a pinned axis's start orders a milestone set too"
    );
}

#[test]
fn a_range_overlaps_its_window_binding_the_end_first_and_pages_in_continuation_order() {
    let model = model();
    let range = TemporalSelection::Range(
        Operand::Managed(Value::Timestamp(instant("2024-03-01T00:00:00Z"))),
        Operand::Managed(Value::Timestamp(instant("2024-07-01T00:00:00Z"))),
    );
    let page = planned(
        &model,
        &PRICE,
        query(label_is("A"), Some(range), TemporalSelection::Latest),
    )
    .paged(1, 0)
    .unwrap();
    assert_eq!(
        rendered(&model, &page, ReadLock::None),
        (
            "select t0.id, t0.label, t0.from_z, t0.thru_z, t0.in_z, t0.out_z from px.price t0 \
             where t0.label = ? and t0.from_z < ? and t0.thru_z > ? and t0.out_z = ? \
             order by t0.id asc, t0.from_z asc, t0.in_z asc limit ? offset ?"
                .to_owned(),
            vec![
                Bind::Scalar(Value::String("A".into())),
                timestamp("2024-07-01T00:00:00Z"),
                timestamp("2024-03-01T00:00:00Z"),
                Bind::TemporalBound(TemporalBound::Infinity),
                Bind::Scalar(Value::Int64(2)),
                Bind::Scalar(Value::Int64(0)),
            ]
        )
    );
}

#[test]
fn an_authored_sort_key_over_a_start_is_not_appended_again() {
    let model = model();
    let plan = planned(
        &model,
        &BALANCE,
        ObjectQuery {
            order_by: vec![SortKey {
                attribute: Path::member("txStart"),
                direction: SortDirection::Descending,
                nulls: NullPlacement::default(),
            }],
            ..query(Predicate::Constant(true), None, TemporalSelection::History)
        },
    );
    assert_eq!(
        rendered(&model, &plan, ReadLock::None).0,
        "select t0.id, t0.label, t0.in_z, t0.out_z from px.balance t0 \
         order by t0.in_z desc, t0.id asc"
    );
}

#[test]
fn a_locking_page_of_milestones_joins_back_on_each_milestone_s_physical_key() {
    let model = model();
    let page = planned(
        &model,
        &BALANCE,
        query(Predicate::Constant(true), None, TemporalSelection::History),
    )
    .paged(1, 1)
    .unwrap();
    assert_eq!(
        rendered(&model, &page, ReadLock::Shared).0,
        "select t0.id, t0.label, t0.in_z, t0.out_z \
         from (select t0.id, t0.out_z from px.balance t0 \
         order by t0.id asc, t0.in_z asc limit ? offset ?) p \
         join px.balance t0 on p.id = t0.id and p.out_z = t0.out_z \
         order by t0.id asc, t0.in_z asc for share of t0"
    );
}

#[test]
fn a_stream_seeking_past_an_end_binds_its_carrier_as_the_bound_it_was_read() {
    let model = model();
    let by_end = ObjectQuery {
        order_by: vec![SortKey {
            attribute: Path::member("txEnd"),
            direction: SortDirection::Ascending,
            nulls: NullPlacement::default(),
        }],
        ..query(Predicate::Constant(true), None, TemporalSelection::History)
    };
    let after = |end: StoredValue| {
        planned(&model, &BALANCE, by_end.clone())
            .streamed(1)
            .unwrap()
            .continued(Continuation {
                delivered: 1,
                coordinate: Box::new([
                    end,
                    StoredValue::Value(Value::Int64(1)),
                    StoredValue::Value(Value::Timestamp(instant("2024-01-01T00:00:00Z"))),
                ]),
            })
    };
    let (text, binds) = rendered(
        &model,
        &after(StoredValue::TemporalBound(TemporalBound::Infinity)),
        ReadLock::None,
    );
    assert!(
        text.contains("order by t0.out_z asc, t0.id asc, t0.in_z asc"),
        "{text}"
    );
    assert_eq!(binds[0], Bind::TemporalBound(TemporalBound::Infinity));
    let june = instant("2024-06-01T00:00:00Z");
    let (_, binds) = rendered(
        &model,
        &after(StoredValue::TemporalBound(TemporalBound::At(june))),
        ReadLock::None,
    );
    assert_eq!(
        binds[0],
        Bind::TemporalBound(TemporalBound::At(june)),
        "a finite end binds as a bound too"
    );
    let null_end = after(StoredValue::Value(Value::Null));
    let (text, binds) = rendered(&model, &null_end, ReadLock::None);
    assert!(text.contains("t0.out_z is null"), "{text}");
    assert!(
        !binds
            .iter()
            .any(|bind| matches!(bind, Bind::TemporalBound(_))),
        "a null end binds no bound: {binds:?}"
    );
    let undecoded = NativeCell::new(1184, [0x80, 0, 0, 0, 0, 0, 0, 0]);
    let (_, binds) = rendered(
        &model,
        &after(StoredValue::Native(undecoded.clone())),
        ReadLock::None,
    );
    assert_eq!(
        binds[0],
        Bind::Native(undecoded),
        "an end no milestone holds binds back as it was fetched"
    );
}

#[test]
fn one_template_serves_every_instant_and_only_its_binds_differ() {
    let model = model();
    let as_of = |spelled| {
        planned(
            &model,
            &BALANCE,
            query(Predicate::Constant(true), None, at(spelled)),
        )
    };
    let (march, june) = (as_of("2024-03-01T00:00:00Z"), as_of("2024-06-01T00:00:00Z"));
    assert_eq!(
        StatementShape::read(&march, ReadLock::None),
        StatementShape::read(&june, ReadLock::None)
    );
    let ((march_sql, march_binds), (june_sql, june_binds)) = (
        rendered(&model, &march, ReadLock::None),
        rendered(&model, &june, ReadLock::None),
    );
    assert_eq!(march_sql, june_sql);
    assert_eq!(
        march_sql,
        "select t0.id, t0.label, t0.in_z, t0.out_z from px.balance t0 \
         where t0.in_z <= ? and t0.out_z > ?"
    );
    assert_eq!(
        june_binds,
        [
            timestamp("2024-06-01T00:00:00Z"),
            timestamp("2024-06-01T00:00:00Z")
        ]
    );
    assert_ne!(march_binds, june_binds);
    let latest = planned(
        &model,
        &BALANCE,
        query(Predicate::Constant(true), None, TemporalSelection::Latest),
    );
    assert_ne!(
        StatementShape::read(&latest, ReadLock::None),
        StatementShape::read(&march, ReadLock::None),
        "a selection's kind is the statement's to spell"
    );
}

#[test]
fn a_disjunctive_predicate_is_grouped_before_the_temporal_term() {
    let model = model();
    let plan = planned(
        &model,
        &BALANCE,
        query(
            Predicate::Or(vec![label_is("A"), label_is("B")]),
            None,
            TemporalSelection::Latest,
        ),
    );
    assert_eq!(
        rendered(&model, &plan, ReadLock::None).0,
        "select t0.id, t0.label, t0.in_z, t0.out_z from px.balance t0 \
         where (t0.label = ? or t0.label = ?) and t0.out_z = ?"
    );
}

#[test]
fn a_locking_page_joins_back_on_the_whole_physical_key() {
    let model = model();
    let page = planned(
        &model,
        &PRICE,
        query(
            Predicate::Constant(true),
            Some(TemporalSelection::Latest),
            TemporalSelection::Latest,
        ),
    )
    .paged(2, 0)
    .unwrap();
    assert_eq!(
        rendered(&model, &page, ReadLock::Shared),
        (
            "select t0.id, t0.label, t0.from_z, t0.thru_z, t0.in_z, t0.out_z \
             from (select t0.id, t0.out_z, t0.thru_z from px.price t0 \
             where t0.thru_z = ? and t0.out_z = ? order by t0.id asc limit ? offset ?) p \
             join px.price t0 on p.id = t0.id and p.out_z = t0.out_z and p.thru_z = t0.thru_z \
             order by t0.id asc for share of t0"
                .to_owned(),
            vec![
                Bind::TemporalBound(TemporalBound::Infinity),
                Bind::TemporalBound(TemporalBound::Infinity),
                Bind::Scalar(Value::Int64(3)),
                Bind::Scalar(Value::Int64(0)),
            ]
        )
    );
}
