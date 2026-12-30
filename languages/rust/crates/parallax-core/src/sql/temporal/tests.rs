use std::borrow::Cow;
use std::num::NonZeroUsize;

use crate::database_binding::{DatabaseBinding, DatabaseLocation, resolve};
use crate::dialect::Dialect;
use crate::form_model;
use crate::model::{
    AttributeDeclaration, DomainModel, EntityDeclaration, EntityIdentity, EntityReference,
    IndexDeclaration, Inheritance, InheritanceStrategy, PrimaryKeyGeneration,
    RelationshipCardinality, RelationshipDeclaration, Temporality,
};
use crate::model::{NullPlacement, SortDirection};
use crate::object_key::ModelObjectKey;
use crate::object_query::{
    IncludePath, IncludeSegment, ObjectQuery, SortKey, TemporalSelection, TemporalSelections,
};
use crate::port::{Bind, NativeCell};
use crate::predicate::{Comparison, FieldPath, Predicate, Quantifier};
use crate::read_planning::{Continuation, ReadPlan};
use crate::row::FetchedCell;
use crate::sql::{ReadInputs, ReadLock, StatementCache, StatementShape, Window};
use crate::temporal_read::{CoverageTerm, TemporalBound, TemporalCoordinate, TemporalInterval};
use crate::value::{NeutralType, Timestamp, Value};
use crate::wire::ScalarInput;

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

fn at(spelled: &str) -> TemporalSelection<ScalarInput> {
    TemporalSelection::AsOf(ScalarInput::Value(Value::Timestamp(instant(spelled))))
}

fn query(
    predicate: Predicate,
    valid: Option<TemporalSelection<ScalarInput>>,
    tx: TemporalSelection<ScalarInput>,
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
        subject: FieldPath::field("label"),
        operand: ScalarInput::Value(Value::String(label.into())),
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
    let binding = DatabaseBinding::new(
        &Dialect::POSTGRES,
        "schema",
        Some(DatabaseLocation::new(vec!["px".to_owned()])),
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
        ScalarInput::Value(Value::Timestamp(instant("2024-03-01T00:00:00Z"))),
        ScalarInput::Value(Value::Timestamp(instant("2024-07-01T00:00:00Z"))),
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
                attribute: FieldPath::field("txStart"),
                direction: Some(SortDirection::Descending),
                nulls: Some(NullPlacement::default()),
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
            attribute: FieldPath::field("txEnd"),
            direction: Some(SortDirection::Ascending),
            nulls: Some(NullPlacement::default()),
        }],
        ..query(Predicate::Constant(true), None, TemporalSelection::History)
    };
    let after = |end: FetchedCell| {
        planned(&model, &BALANCE, by_end.clone())
            .streamed(1)
            .unwrap()
            .continued(Continuation {
                delivered: 1,
                coordinate: Box::new([
                    end,
                    FetchedCell::Value(Value::Int64(1)),
                    FetchedCell::Value(Value::Timestamp(instant("2024-01-01T00:00:00Z"))),
                ]),
            })
    };
    let (text, binds) = rendered(
        &model,
        &after(FetchedCell::TemporalBound(TemporalBound::Infinity)),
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
        &after(FetchedCell::TemporalBound(TemporalBound::At(june))),
        ReadLock::None,
    );
    assert_eq!(
        binds[0],
        Bind::TemporalBound(TemporalBound::At(june)),
        "a finite end binds as a bound too"
    );
    let null_end = after(FetchedCell::Value(Value::Null));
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
        &after(FetchedCell::Native(undecoded.clone())),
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

/// A Valid-Time window as its start and its end, none for an open end.
type Spelled<'s> = (&'s str, Option<&'s str>);

/// The coverage read of the objects `terms` names, each by its key and its
/// Valid-Time windows, none for a current row.
fn coverage(
    model: &DomainModel,
    entity: &EntityIdentity,
    terms: &[(i64, Option<&[Spelled<'_>]>)],
) -> ReadPlan {
    let entity = model.entity(entity).unwrap();
    let terms: Vec<CoverageTerm> = terms
        .iter()
        .map(|(id, windows)| CoverageTerm {
            key: ModelObjectKey::read(entity, |_| Ok::<_, ()>(Value::Int64(*id))).unwrap(),
            windows: windows.map(|windows| {
                windows
                    .iter()
                    .map(|(start, end)| {
                        TemporalInterval::new(
                            instant(start),
                            end.map_or(TemporalBound::Infinity, |end| {
                                TemporalBound::At(instant(end))
                            }),
                        )
                    })
                    .collect()
            }),
        })
        .collect();
    ReadPlan::coverage(entity, &terms).unwrap()
}

#[test]
fn a_transaction_time_coverage_read_keys_one_object_by_equality_and_several_by_membership() {
    let model = model();
    let one = coverage(&model, &BALANCE, &[(1, None)]);
    assert_eq!(
        rendered(&model, &one, ReadLock::None),
        (
            "select t0.id, t0.label, t0.in_z, t0.out_z from px.balance t0 \
             where t0.id = ? and t0.out_z = ?"
                .to_owned(),
            vec![
                Bind::Scalar(Value::Int64(1)),
                Bind::TemporalBound(TemporalBound::Infinity),
            ]
        )
    );
    let several = coverage(&model, &BALANCE, &[(1, None), (2, None)]);
    assert_eq!(
        rendered(&model, &several, ReadLock::Shared).0,
        "select t0.id, t0.label, t0.in_z, t0.out_z from px.balance t0 \
         where t0.id = any(cast(? as bigint[])) and t0.out_z = ? for share of t0",
        "a Locking coverage read shares what it reads, in no order"
    );
}

#[test]
fn a_bitemporal_coverage_read_binds_each_window_s_end_comparison_first_and_omits_an_open_upper() {
    let model = model();
    let one = coverage(
        &model,
        &PRICE,
        &[(
            1,
            Some(&[
                ("2024-03-01T00:00:00Z", Some("2024-05-01T00:00:00Z")),
                ("2024-07-01T00:00:00Z", None),
            ]),
        )],
    );
    assert_eq!(
        rendered(&model, &one, ReadLock::None),
        (
            "select t0.id, t0.label, t0.from_z, t0.thru_z, t0.in_z, t0.out_z from px.price t0 \
             where t0.id = ? and ((t0.thru_z > ? and t0.from_z < ?) or t0.thru_z > ?) \
             and t0.out_z = ?"
                .to_owned(),
            vec![
                Bind::Scalar(Value::Int64(1)),
                timestamp("2024-03-01T00:00:00Z"),
                timestamp("2024-05-01T00:00:00Z"),
                timestamp("2024-07-01T00:00:00Z"),
                Bind::TemporalBound(TemporalBound::Infinity),
            ]
        )
    );
    let several = coverage(
        &model,
        &PRICE,
        &[
            (
                1,
                Some(&[("2024-03-01T00:00:00Z", Some("2024-05-01T00:00:00Z"))]),
            ),
            (2, Some(&[("2024-06-01T00:00:00Z", None)])),
        ],
    );
    assert_eq!(
        rendered(&model, &several, ReadLock::None).0,
        "select t0.id, t0.label, t0.from_z, t0.thru_z, t0.in_z, t0.out_z from px.price t0 \
         where ((t0.id = ? and t0.thru_z > ? and t0.from_z < ?) or (t0.id = ? and t0.thru_z > ?)) \
         and t0.out_z = ?"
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

const POLICY: EntityIdentity = EntityIdentity::new(None, "Policy");
const COVERAGE: EntityIdentity = EntityIdentity::new(None, "Coverage");
const AGENT: EntityIdentity = EntityIdentity::new(None, "Agent");
const DESK: EntityIdentity = EntityIdentity::new(None, "Desk");
const INSTRUMENT: EntityIdentity = EntityIdentity::new(None, "Instrument");
const BOND: EntityIdentity = EntityIdentity::new(None, "Bond");
const RATE: EntityIdentity = EntityIdentity::new(None, "Rate");
const DEPOSIT_RATE: EntityIdentity = EntityIdentity::new(None, "DepositRate");
const SHEET: EntityIdentity = EntityIdentity::new(None, "Sheet");

/// Bitemporal policies holding bitemporal coverages, each policy reaching
/// its agent of Transaction Time alone by a unique reference that is not
/// the agent's key, and each coverage and nontemporal desk reaching an
/// agent by its key.
fn cover() -> DomainModel {
    let key = || {
        AttributeDeclaration::new("id", NeutralType::Int64, None)
            .primary_key(Some(PrimaryKeyGeneration::ApplicationAssigned))
    };
    let number = |name| AttributeDeclaration::new(name, NeutralType::Int64, None).nullable(true);
    let text = |name| AttributeDeclaration::new(name, NeutralType::String, None).nullable(true);
    let defining = |name, cardinality, source, target, attribute| {
        RelationshipDeclaration::defining(
            name,
            cardinality,
            source,
            EntityReference::Exact(target),
            attribute,
            false,
        )
    };
    form_model(vec![
        EntityDeclaration::new(POLICY)
            .table(Some("policy"))
            .temporality(Some(Temporality::Bitemporal))
            .attributes([key(), text("name")])
            .relationships([
                defining(
                    "coverages",
                    RelationshipCardinality::OneToMany,
                    "id",
                    COVERAGE,
                    "policyId",
                ),
                defining(
                    "agent",
                    RelationshipCardinality::OneToOne,
                    "id",
                    AGENT,
                    "policyId",
                ),
            ]),
        EntityDeclaration::new(COVERAGE)
            .table(Some("coverage"))
            .temporality(Some(Temporality::Bitemporal))
            .attributes([
                key(),
                number("policyId"),
                number("agentId"),
                number("amount"),
            ])
            .relationships([
                RelationshipDeclaration::reverse(
                    "policy",
                    EntityReference::Exact(POLICY),
                    "coverages",
                ),
                defining(
                    "agent",
                    RelationshipCardinality::ManyToOne,
                    "agentId",
                    AGENT,
                    "id",
                ),
            ]),
        EntityDeclaration::new(AGENT)
            .table(Some("agent"))
            .temporality(Some(Temporality::TransactionTime))
            .attributes([key(), number("policyId"), text("code")])
            .indices([IndexDeclaration::new("agent_policy", ["policyId"], true)])
            .relationships([defining(
                "policy",
                RelationshipCardinality::ManyToOne,
                "policyId",
                POLICY,
                "id",
            )]),
        EntityDeclaration::new(DESK)
            .table(Some("desk"))
            .attributes([key(), number("agentId")])
            .relationships([defining(
                "agent",
                RelationshipCardinality::ManyToOne,
                "agentId",
                AGENT,
                "id",
            )]),
    ])
    .unwrap()
}

/// Bitemporal instruments sharing one table under a tag, bitemporal rates
/// taking a table per concrete, and a sheet holding rates and reaching a
/// bond and a deposit rate by references each concrete declares unique.
fn families() -> DomainModel {
    let key = || {
        AttributeDeclaration::new("id", NeutralType::Int64, None)
            .primary_key(Some(PrimaryKeyGeneration::ApplicationAssigned))
    };
    let number = |name| AttributeDeclaration::new(name, NeutralType::Int64, None).nullable(true);
    let text = |name| AttributeDeclaration::new(name, NeutralType::String, None).nullable(true);
    let concrete =
        |identity, table: Option<&'static str>, parent, tag: Option<&'static str>, attribute| {
            EntityDeclaration::new(identity)
                .table(table)
                .attributes([attribute])
                .inheritance(Some(Inheritance::ConcreteSubtype {
                    parent: EntityReference::Exact(parent),
                    tag_value: tag.map(Cow::Borrowed),
                }))
        };
    form_model(vec![
        EntityDeclaration::new(INSTRUMENT)
            .table(Some("instrument"))
            .temporality(Some(Temporality::Bitemporal))
            .attributes([key(), number("price")])
            .inheritance(Some(Inheritance::Root(
                InheritanceStrategy::TablePerHierarchy {
                    tag_column: Cow::Borrowed("kind"),
                },
            ))),
        concrete(BOND, None, INSTRUMENT, Some("bond"), number("coupon"))
            .attributes([number("sheetId")])
            .indices([IndexDeclaration::new("bond_sheet", ["sheetId"], true)]),
        concrete(
            EntityIdentity::new(None, "Stock"),
            None,
            INSTRUMENT,
            Some("stock"),
            text("ticker"),
        ),
        EntityDeclaration::new(RATE)
            .temporality(Some(Temporality::Bitemporal))
            .attributes([key(), number("sheetId")])
            .inheritance(Some(Inheritance::Root(
                InheritanceStrategy::TablePerConcreteSubtype,
            ))),
        concrete(
            DEPOSIT_RATE,
            Some("deposit_rate"),
            RATE,
            None,
            text("grade"),
        )
        .attributes([number("ownerId")])
        .indices([IndexDeclaration::new("deposit_owner", ["ownerId"], true)]),
        concrete(
            EntityIdentity::new(None, "LoanRate"),
            Some("loan_rate"),
            RATE,
            None,
            number("spread"),
        ),
        EntityDeclaration::new(SHEET)
            .table(Some("sheet"))
            .temporality(Some(Temporality::Bitemporal))
            .attributes([key(), text("name")])
            .relationships([
                RelationshipDeclaration::defining(
                    "rates",
                    RelationshipCardinality::OneToMany,
                    "id",
                    EntityReference::Exact(RATE),
                    "sheetId",
                    false,
                ),
                RelationshipDeclaration::defining(
                    "bond",
                    RelationshipCardinality::OneToOne,
                    "id",
                    EntityReference::Exact(BOND),
                    "sheetId",
                    false,
                ),
                RelationshipDeclaration::defining(
                    "deposit",
                    RelationshipCardinality::OneToOne,
                    "id",
                    EntityReference::Exact(DEPOSIT_RATE),
                    "ownerId",
                    false,
                ),
            ]),
    ])
    .unwrap()
}

const JUNE: &str = "2024-06-01T00:00:00Z";
const MARCH: &str = "2024-03-01T00:00:00Z";

fn infinity() -> Bind {
    Bind::TemporalBound(TemporalBound::Infinity)
}

fn compared(subject: &str, value: Value) -> Predicate {
    Predicate::Compare {
        operator: Comparison::Eq,
        subject: FieldPath::parse(subject).unwrap(),
        operand: ScalarInput::Value(value),
    }
}

/// The text after the select list of `plan`'s root statement, and its
/// binds.
fn navigated(model: &DomainModel, plan: &ReadPlan) -> (String, Vec<Bind>) {
    let (sql, binds) = rendered(model, plan, ReadLock::None);
    let (_, from) = sql.split_once(" from ").unwrap();
    (from.to_owned(), binds)
}

/// The statement text of `plan`'s fetch at `fetch`, and its binds over no
/// parent key.
fn fetched(model: &DomainModel, plan: &ReadPlan, fetch: u32) -> (String, Vec<Bind>) {
    let request = plan.fetch(fetch).request.as_ref().unwrap();
    rendered_as(
        model,
        plan,
        &StatementShape::fetch(request, Window::Whole, ReadLock::None),
    )
}

fn included(query: ObjectQuery, path: &[&'static str]) -> ObjectQuery {
    ObjectQuery {
        includes: vec![IncludePath {
            applies_to: None,
            segments: path
                .iter()
                .map(|&segment| IncludeSegment::from(FieldPath::field(segment)))
                .collect(),
        }],
        ..query
    }
}

fn no_parent_key() -> Bind {
    Bind::Array(NeutralType::Int64, Vec::new())
}

#[test]
fn a_relationship_test_reads_its_target_at_the_root_s_coordinates_after_its_condition() {
    let model = cover();
    let plan = planned(
        &model,
        &POLICY,
        query(
            Predicate::Quantified {
                quantifier: Quantifier::Any,
                path: FieldPath::parse("Policy.coverages").unwrap(),
                condition: Some(Box::new(Predicate::Compare {
                    operator: Comparison::GreaterThanEquals,
                    subject: FieldPath::field("amount"),
                    operand: ScalarInput::Value(Value::Int64(600)),
                })),
            },
            Some(TemporalSelection::Latest),
            TemporalSelection::Latest,
        ),
    );
    assert_eq!(
        navigated(&model, &plan),
        (
            "px.policy t0 where exists (select 1 from px.coverage t1 \
             where t1.policy_id = t0.id and t1.amount >= ? and t1.thru_z = ? and t1.out_z = ?) \
             and t0.thru_z = ? and t0.out_z = ?"
                .to_owned(),
            vec![
                Bind::Scalar(Value::Int64(600)),
                infinity(),
                infinity(),
                infinity(),
                infinity(),
            ]
        )
    );
}

#[test]
fn a_shared_join_carries_a_root_coordinate_across_a_target_that_lacks_its_axis() {
    let model = cover();
    let plan = planned(
        &model,
        &COVERAGE,
        query(
            compared("Coverage.agent.policy.name", Value::String("North".into())),
            Some(at(JUNE)),
            at(MARCH),
        ),
    );
    assert_eq!(
        navigated(&model, &plan),
        (
            "px.coverage t0 \
             left join px.agent t1 on t1.id = t0.agent_id and t1.in_z <= ? and t1.out_z > ? \
             left join px.policy t2 on t2.id = t1.policy_id \
             and t2.from_z <= ? and t2.thru_z > ? and t2.in_z <= ? and t2.out_z > ? \
             where t2.name = ? \
             and t0.from_z <= ? and t0.thru_z > ? and t0.in_z <= ? and t0.out_z > ?"
                .to_owned(),
            vec![
                timestamp(MARCH),
                timestamp(MARCH),
                timestamp(JUNE),
                timestamp(JUNE),
                timestamp(MARCH),
                timestamp(MARCH),
                Bind::Scalar(Value::String("North".into())),
                timestamp(JUNE),
                timestamp(JUNE),
                timestamp(MARCH),
                timestamp(MARCH),
            ]
        ),
        "the agent's key proves one milestone at any coordinates"
    );
}

#[test]
fn a_unique_reference_proves_one_milestone_only_where_every_axis_reads_at_latest() {
    let model = cover();
    let code_of_agent = |tx| {
        let plan = planned(
            &model,
            &POLICY,
            query(
                compared("Policy.agent.code", Value::String("A7".into())),
                Some(TemporalSelection::Latest),
                tx,
            ),
        );
        navigated(&model, &plan)
    };
    assert_eq!(
        code_of_agent(TemporalSelection::Latest),
        (
            "px.policy t0 left join px.agent t1 on t1.policy_id = t0.id and t1.out_z = ? \
             where t1.code = ? and t0.thru_z = ? and t0.out_z = ?"
                .to_owned(),
            vec![
                infinity(),
                Bind::Scalar(Value::String("A7".into())),
                infinity(),
                infinity(),
            ]
        )
    );
    assert_eq!(
        code_of_agent(at(MARCH)),
        (
            "px.policy t0 where (select t1.code from px.agent t1 \
             where t1.policy_id = t0.id and t1.in_z <= ? and t1.out_z > ?) = ? \
             and t0.thru_z = ? and t0.in_z <= ? and t0.out_z > ?"
                .to_owned(),
            vec![
                timestamp(MARCH),
                timestamp(MARCH),
                Bind::Scalar(Value::String("A7".into())),
                infinity(),
                timestamp(MARCH),
                timestamp(MARCH),
            ]
        ),
        "at a past instant several milestones may hold the reference, so each read asserts one"
    );
}

#[test]
fn a_subquery_confined_to_a_join_repeats_the_join_s_temporal_terms_where_it_binds_them() {
    let model = cover();
    let plan = planned(
        &model,
        &COVERAGE,
        query(
            compared("Coverage.policy.agent.code", Value::String("A7".into())),
            Some(at(JUNE)),
            at(MARCH),
        ),
    );
    let policy_terms = [
        timestamp(JUNE),
        timestamp(JUNE),
        timestamp(MARCH),
        timestamp(MARCH),
    ];
    assert_eq!(
        navigated(&model, &plan),
        (
            "px.coverage t0 left join px.policy t1 on t1.id = t0.policy_id \
             and t1.from_z <= ? and t1.thru_z > ? and t1.in_z <= ? and t1.out_z > ? \
             where (select t2.code from px.agent t2 \
             where t2.policy_id = t1.id and t2.in_z <= ? and t2.out_z > ? \
             and t1.id = t0.policy_id \
             and t1.from_z <= ? and t1.thru_z > ? and t1.in_z <= ? and t1.out_z > ?) = ? \
             and t0.from_z <= ? and t0.thru_z > ? and t0.in_z <= ? and t0.out_z > ?"
                .to_owned(),
            policy_terms
                .iter()
                .cloned()
                .chain([timestamp(MARCH), timestamp(MARCH)])
                .chain(policy_terms.iter().cloned())
                .chain([Bind::Scalar(Value::String("A7".into()))])
                .chain(policy_terms.iter().cloned())
                .collect()
        )
    );
}

#[test]
fn a_nontemporal_root_reaches_a_temporal_target_at_latest() {
    let model = cover();
    let plan = planned(
        &model,
        &DESK,
        ObjectQuery::filtered(compared("Desk.agent.code", Value::String("A7".into()))),
    );
    assert_eq!(
        navigated(&model, &plan),
        (
            "px.desk t0 left join px.agent t1 on t1.id = t0.agent_id and t1.out_z = ? \
             where t1.code = ?"
                .to_owned(),
            vec![infinity(), Bind::Scalar(Value::String("A7".into()))]
        )
    );
}

#[test]
fn an_include_reads_each_level_after_its_gathered_keys_at_the_root_s_coordinates() {
    let model = cover();
    let plan = planned(
        &model,
        &POLICY,
        included(
            query(
                Predicate::Constant(true),
                Some(at(JUNE)),
                TemporalSelection::Latest,
            ),
            &["coverages", "agent"],
        ),
    );
    assert_eq!(
        fetched(&model, &plan, 1),
        (
            "select t0.id, t0.policy_id, t0.agent_id, t0.amount, \
             t0.from_z, t0.thru_z, t0.in_z, t0.out_z from px.coverage t0 \
             where t0.policy_id = any(cast(? as bigint[])) \
             and t0.from_z <= ? and t0.thru_z > ? and t0.out_z = ?"
                .to_owned(),
            vec![
                no_parent_key(),
                timestamp(JUNE),
                timestamp(JUNE),
                infinity(),
            ]
        )
    );
    assert_eq!(
        fetched(&model, &plan, 2),
        (
            "select t0.id, t0.policy_id, t0.code, t0.in_z, t0.out_z from px.agent t0 \
             where t0.id = any(cast(? as bigint[])) and t0.out_z = ?"
                .to_owned(),
            vec![no_parent_key(), infinity()]
        )
    );
    let agents = planned(
        &model,
        &AGENT,
        included(
            query(Predicate::Constant(true), None, at(MARCH)),
            &["policy"],
        ),
    );
    assert_eq!(
        fetched(&model, &agents, 1).0,
        "select t0.id, t0.name, t0.from_z, t0.thru_z, t0.in_z, t0.out_z from px.policy t0 \
         where t0.id = any(cast(? as bigint[])) \
         and t0.thru_z = ? and t0.in_z <= ? and t0.out_z > ?",
        "an axis the root does not declare reads Latest"
    );
    let desks = planned(
        &model,
        &DESK,
        included(ObjectQuery::filtered(Predicate::Constant(true)), &["agent"]),
    );
    assert_eq!(
        fetched(&model, &desks, 1).0,
        "select t0.id, t0.policy_id, t0.code, t0.in_z, t0.out_z from px.agent t0 \
         where t0.id = any(cast(? as bigint[])) and t0.out_z = ?"
    );
}

#[test]
fn an_included_position_stands_at_the_pin_its_root_s_coordinates_reach_it_at() {
    let model = cover();
    let plan = planned(
        &model,
        &COVERAGE,
        included(
            query(Predicate::Constant(true), Some(at(JUNE)), at(MARCH)),
            &["agent", "policy"],
        ),
    );
    let pin = |tree_position| plan.includes().pin(tree_position, None);
    assert_eq!(
        pin(1).map(|pin| (pin.valid_time(), pin.tx_time())),
        Some((None, TemporalCoordinate::At(instant(MARCH))))
    );
    assert_eq!(
        pin(2).map(|pin| (pin.valid_time(), pin.tx_time())),
        Some((
            Some(TemporalCoordinate::At(instant(JUNE))),
            TemporalCoordinate::At(instant(MARCH))
        )),
        "a Valid-Time coordinate crosses an entity of Transaction Time alone"
    );
    let desks = planned(
        &model,
        &DESK,
        included(ObjectQuery::filtered(Predicate::Constant(true)), &["agent"]),
    );
    assert_eq!(desks.includes().pin(0, None), None);
    assert_eq!(
        desks.includes().pin(1, None).map(|pin| pin.tx_time()),
        Some(TemporalCoordinate::Latest)
    );
}

#[test]
fn a_shared_table_reads_its_terms_before_the_tag_of_the_concrete_it_selects() {
    let model = families();
    let read = |entity: &EntityIdentity| {
        let plan = planned(
            &model,
            entity,
            query(
                Predicate::Constant(true),
                Some(at(JUNE)),
                TemporalSelection::Latest,
            ),
        );
        navigated(&model, &plan)
    };
    assert_eq!(
        read(&INSTRUMENT),
        (
            "px.instrument t0 where t0.from_z <= ? and t0.thru_z > ? and t0.out_z = ?".to_owned(),
            vec![timestamp(JUNE), timestamp(JUNE), infinity()]
        )
    );
    assert_eq!(
        read(&BOND),
        (
            "px.instrument t0 \
             where t0.from_z <= ? and t0.thru_z > ? and t0.out_z = ? and t0.kind = ?"
                .to_owned(),
            vec![
                timestamp(JUNE),
                timestamp(JUNE),
                infinity(),
                Bind::Scalar(Value::String("bond".into())),
            ]
        )
    );
}

#[test]
fn each_branch_of_a_union_of_concrete_tables_repeats_its_terms_after_its_gathered_keys() {
    let model = families();
    let latest_june = || {
        query(
            Predicate::Constant(true),
            Some(at(JUNE)),
            TemporalSelection::Latest,
        )
    };
    let terms = [timestamp(JUNE), timestamp(JUNE), infinity()];
    let rates = planned(&model, &RATE, latest_june());
    let (sql, binds) = rendered(&model, &rates, ReadLock::None);
    assert_eq!(
        sql.matches("where t0.from_z <= ? and t0.thru_z > ? and t0.out_z = ?")
            .count(),
        2,
        "{sql}"
    );
    assert_eq!(binds, [terms.clone(), terms.clone()].concat());
    let deposits = planned(&model, &DEPOSIT_RATE, latest_june());
    assert_eq!(
        navigated(&model, &deposits),
        (
            "px.deposit_rate t0 where t0.from_z <= ? and t0.thru_z > ? and t0.out_z = ?".to_owned(),
            terms.to_vec()
        )
    );
    let sheets = planned(&model, &SHEET, included(latest_june(), &["rates"]));
    let (sql, binds) = fetched(&model, &sheets, 1);
    assert_eq!(
        sql.matches(
            "where t0.sheet_id = any(cast(? as bigint[])) \
             and t0.from_z <= ? and t0.thru_z > ? and t0.out_z = ?"
        )
        .count(),
        2,
        "{sql}"
    );
    let branch: Vec<Bind> = std::iter::once(no_parent_key()).chain(terms).collect();
    assert_eq!(binds, [branch.clone(), branch].concat());
}

#[test]
fn a_navigation_from_a_scanned_axis_reads_its_target_at_latest_there() {
    let model = cover();
    let plan = planned(
        &model,
        &COVERAGE,
        query(
            compared("Coverage.policy.name", Value::String("Home".into())),
            Some(TemporalSelection::History),
            at(MARCH),
        ),
    );
    assert_eq!(
        navigated(&model, &plan),
        (
            "px.coverage t0 left join px.policy t1 on t1.id = t0.policy_id \
             and t1.thru_z = ? and t1.in_z <= ? and t1.out_z > ? \
             where t1.name = ? and t0.in_z <= ? and t0.out_z > ? \
             order by t0.id asc, t0.from_z asc, t0.in_z asc"
                .to_owned(),
            vec![
                infinity(),
                timestamp(MARCH),
                timestamp(MARCH),
                Bind::Scalar(Value::String("Home".into())),
                timestamp(MARCH),
                timestamp(MARCH),
            ]
        )
    );
}

#[test]
fn a_unique_key_a_concrete_subtype_declares_proves_one_row_of_its_table() {
    let model = families();
    let read = |subject: &str, value: Value| {
        let plan = planned(
            &model,
            &SHEET,
            query(
                compared(subject, value),
                Some(TemporalSelection::Latest),
                TemporalSelection::Latest,
            ),
        );
        navigated(&model, &plan).0
    };
    assert_eq!(
        read("Sheet.bond.price", Value::Int64(5)),
        "px.sheet t0 left join px.instrument t1 on t1.sheet_id = t0.id \
         and t1.thru_z = ? and t1.out_z = ? and t1.kind = ? \
         where t1.price = ? and t0.thru_z = ? and t0.out_z = ?"
    );
    assert_eq!(
        read("Sheet.deposit.grade", Value::String("A".into())),
        "px.sheet t0 left join px.deposit_rate t1 on t1.owner_id = t0.id \
         and t1.thru_z = ? and t1.out_z = ? \
         where t1.grade = ? and t0.thru_z = ? and t0.out_z = ?"
    );
}
