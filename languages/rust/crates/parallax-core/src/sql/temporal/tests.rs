use std::num::NonZeroUsize;

use crate::database_binding::{Binding, Location, resolve};
use crate::dialect::Dialect;
use crate::form_model;
use crate::model::{
    AttributeDeclaration, DomainModel, EntityDeclaration, EntityIdentity, PrimaryKeyGeneration,
    Temporality,
};
use crate::neutral_type::NeutralType;
use crate::object_query::{ObjectQuery, TemporalSelection, TemporalSelections};
use crate::port::Bind;
use crate::predicate::{Comparison, Operand, Path, Predicate};
use crate::read_planning::ReadPlan;
use crate::sql::{ReadInputs, ReadLock, StatementCache, StatementShape};
use crate::temporal_read::TemporalBound;
use crate::value::Value;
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

/// Planning refuses a scan until it is executed, so the shape is the
/// first place a History selection reaches.
#[test]
fn a_history_selection_leaves_its_dimension_unconditioned() {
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
    let mut shape = StatementShape::read(&plan, ReadLock::None);
    let StatementShape::Read { temporal, .. } = &mut shape else {
        panic!("a read plan renders a read")
    };
    temporal.tx = Some(TemporalSelection::History);
    assert_eq!(
        rendered_as(&model, &plan, &shape),
        (
            "select t0.id, t0.label, t0.from_z, t0.thru_z, t0.in_z, t0.out_z from px.price t0 \
             where t0.from_z <= ? and t0.thru_z > ?"
                .to_owned(),
            vec![
                timestamp("2024-03-01T00:00:00Z"),
                timestamp("2024-03-01T00:00:00Z"),
            ]
        )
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
