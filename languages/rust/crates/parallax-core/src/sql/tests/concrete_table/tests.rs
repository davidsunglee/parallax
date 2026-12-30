use std::borrow::Cow;
use std::num::NonZeroUsize;

use crate::database_binding::{DatabaseBinding, DatabaseLocation, resolve};
use crate::dialect::Dialect;
use crate::form_model;
use crate::model::{
    AttributeDeclaration, DomainModel, EntityDeclaration, EntityIdentity, EntityReference,
    Inheritance, InheritanceStrategy, Multiplicity, NullPlacement, PrimaryKeyGeneration,
    RelationshipCardinality, RelationshipDeclaration, SortDirection,
};
use crate::object_query::{IncludePath, IncludeSegment, ObjectQuery, SortKey};
use crate::port::Bind;
use crate::predicate::{Comparison, FieldPath, Predicate, Quantifier, StringMatch};
use crate::read_planning::{Continuation, ReadPlan};
use crate::row::FetchedCell;
use crate::sql::tests::{
    PAYMENT, billing, locked, narrowed, path, quantified, rendered, selecting, sort, sql, text,
    text_eq,
};
use crate::sql::{ReadInputs, ReadLock, StatementCache, StatementShape};
use crate::value::{NeutralType, Value};
use crate::wire::ScalarInput;

const DOCUMENT: EntityIdentity = EntityIdentity::new(Some("docs"), "Document");
const FINANCIAL: EntityIdentity = EntityIdentity::new(Some("docs"), "FinancialDocument");
const INVOICE: EntityIdentity = EntityIdentity::new(Some("docs"), "Invoice");
const FOLDER: EntityIdentity = EntityIdentity::new(Some("docs"), "Folder");

/// Documents in tables of their own: invoices and receipts under the
/// abstract financial document, and memos directly under the root, each
/// folder holding its documents, one for its cover and its labels, and
/// each invoice's folder its binder.
fn documents() -> DomainModel {
    let text = |name, length| {
        AttributeDeclaration::new(name, NeutralType::String, None).max_length(Some(length))
    };
    let amount = |name| {
        AttributeDeclaration::new(name, NeutralType::numeric(18, 2).unwrap(), None).nullable(true)
    };
    let concrete = |name, table, parent, attribute| {
        EntityDeclaration::new(EntityIdentity::new(Some("docs"), name))
            .table(Some(table))
            .attributes([attribute])
            .inheritance(Some(Inheritance::ConcreteSubtype {
                parent: EntityReference::Exact(parent),
                tag_value: None,
            }))
    };
    form_model(vec![
        EntityDeclaration::new(DOCUMENT)
            .attributes([
                AttributeDeclaration::new("id", NeutralType::Int64, None)
                    .primary_key(Some(PrimaryKeyGeneration::ApplicationAssigned)),
                text("title", 64),
                AttributeDeclaration::new("folderId", NeutralType::Int64, None).nullable(true),
            ])
            .inheritance(Some(Inheritance::Root(
                InheritanceStrategy::TablePerConcreteSubtype,
            ))),
        EntityDeclaration::new(FINANCIAL)
            .attributes([text("currency", 3)])
            .inheritance(Some(Inheritance::AbstractSubtype {
                parent: EntityReference::Exact(DOCUMENT),
            })),
        concrete("Invoice", "invoice", FINANCIAL, amount("amountDue")).relationships([
            RelationshipDeclaration::defining(
                "binder",
                RelationshipCardinality::ManyToOne,
                "folderId",
                EntityReference::Exact(FOLDER),
                "id",
                false,
            ),
        ]),
        concrete("Receipt", "receipt", FINANCIAL, amount("paidAmount")),
        concrete("Memo", "memo", DOCUMENT, text("body", 64).nullable(true)),
        EntityDeclaration::new(FOLDER)
            .table(Some("folder"))
            .attributes([
                AttributeDeclaration::new("id", NeutralType::Int64, None)
                    .primary_key(Some(PrimaryKeyGeneration::ApplicationAssigned)),
                AttributeDeclaration::new("coverId", NeutralType::Int64, None).nullable(true),
                AttributeDeclaration::new("labels", NeutralType::String, None)
                    .multiplicity(Multiplicity::Many),
            ])
            .relationships([
                RelationshipDeclaration::defining(
                    "cover",
                    RelationshipCardinality::ManyToOne,
                    "coverId",
                    EntityReference::Exact(DOCUMENT),
                    "id",
                    false,
                ),
                RelationshipDeclaration::defining(
                    "documents",
                    RelationshipCardinality::OneToMany,
                    "id",
                    EntityReference::Exact(DOCUMENT),
                    "folderId",
                    false,
                ),
            ]),
    ])
    .unwrap()
}

fn documents_read(entity: &EntityIdentity, query: ObjectQuery) -> (DomainModel, ReadPlan) {
    let model = documents();
    let plan = ReadPlan::new(model.entity(entity).unwrap(), query).unwrap();
    (model, plan)
}

const INVOICE_CELLS: &str = "t0.id, t0.title, t0.folder_id, t0.currency, t0.amount_due, \
     cast(null as varchar(64)) body, cast(null as decimal(18, 2)) paid_amount, \
     'Invoice' family_variant from px.invoice t0";
const MEMO_CELLS: &str = "t0.id, t0.title, t0.folder_id, cast(null as varchar(3)) currency, \
     cast(null as decimal(18, 2)) amount_due, t0.body, cast(null as decimal(18, 2)) paid_amount, \
     'Memo' family_variant from px.memo t0";
const RECEIPT_CELLS: &str = "t0.id, t0.title, t0.folder_id, t0.currency, \
     cast(null as decimal(18, 2)) amount_due, cast(null as varchar(64)) body, t0.paid_amount, \
     'Receipt' family_variant from px.receipt t0";

#[test]
fn a_read_of_concretes_in_tables_of_their_own_unions_one_padded_branch_per_table() {
    let everything = || ObjectQuery::filtered(Predicate::Constant(true));
    let (model, root) = documents_read(&DOCUMENT, everything());
    assert_eq!(
        rendered(&model, &root),
        (
            format!(
                "select {INVOICE_CELLS} union all select {MEMO_CELLS} union all select \
                 {RECEIPT_CELLS}"
            ),
            vec![]
        ),
        "each branch projects every cell in tier and declaration order, a typed null where \
         its table stores none, and its concrete's variant spelling"
    );
    let (model, financial) = documents_read(
        &FINANCIAL,
        ObjectQuery::filtered(Predicate::Compare {
            operator: Comparison::Eq,
            subject: FieldPath::field("currency"),
            operand: ScalarInput::Value(Value::String("EUR".into())),
        }),
    );
    assert_eq!(
        rendered(&model, &financial),
        (
            "select t0.id, t0.title, t0.folder_id, t0.currency, t0.amount_due, \
             cast(null as decimal(18, 2)) paid_amount, 'Invoice' family_variant from px.invoice \
             t0 where t0.currency = ? union all select t0.id, t0.title, t0.folder_id, \
             t0.currency, cast(null as decimal(18, 2)) amount_due, t0.paid_amount, 'Receipt' \
             family_variant from px.receipt t0 where t0.currency = ?"
                .to_owned(),
            vec![text("EUR"), text("EUR")]
        ),
        "an abstract subtype reads its own concretes' tables, each binding the condition"
    );
    let (model, invoice) = documents_read(&INVOICE, everything());
    assert_eq!(
        sql(&model, &invoice),
        "select t0.id, t0.title, t0.folder_id, t0.currency, t0.amount_due from px.invoice t0",
        "a concrete reads its own table alone"
    );
}

#[test]
fn a_narrowing_over_tables_of_their_own_reads_only_the_selected_concretes_tables() {
    let narrowed_to = |alternatives: &[&str], predicate| ObjectQuery {
        narrow_to: Some(selecting(alternatives)),
        ..ObjectQuery::filtered(predicate)
    };
    let (model, two) = documents_read(
        &DOCUMENT,
        narrowed_to(&["docs.Invoice", "docs.Memo"], Predicate::Constant(true)),
    );
    assert_eq!(
        sql(&model, &two),
        "select t0.id, t0.title, t0.folder_id, t0.currency, t0.amount_due, \
         cast(null as varchar(64)) body, 'Invoice' family_variant from px.invoice t0 union all \
         select t0.id, t0.title, t0.folder_id, cast(null as varchar(3)) currency, \
         cast(null as decimal(18, 2)) amount_due, t0.body, 'Memo' family_variant from px.memo t0",
        "a branch pads only the cells the selected concretes store"
    );
    let (model, one) = documents_read(
        &DOCUMENT,
        narrowed_to(&["docs.Memo"], Predicate::Constant(true)),
    );
    assert_eq!(
        sql(&model, &one),
        "select t0.id, t0.title, t0.folder_id, t0.body from px.memo t0",
        "one selected concrete reads its own table alone"
    );
    let (model, branches) = documents_read(
        &DOCUMENT,
        ObjectQuery::filtered(Predicate::Or(vec![
            narrowed(&["docs.Memo"], text_eq("body", "x")),
            text_eq("title", "y"),
        ])),
    );
    let (text_of, bound) = rendered(&model, &branches);
    assert!(
        text_of.contains("from px.invoice t0 where 1 = 0 or t0.title = ?")
            && text_of.contains("from px.memo t0 where t0.body = ? or t0.title = ?"),
        "a branch outside the narrowing answers false and binds nothing of its operand: \
         {text_of}"
    );
    assert_eq!(
        bound,
        vec![text("y"), text("x"), text("y"), text("y")],
        "each branch binds what its own text writes"
    );
}

#[test]
fn a_branch_outside_a_narrowing_skips_every_operand_its_condition_binds() {
    let title = |value: &str| ScalarInput::Value(Value::String(value.to_owned()));
    let (model, plan) = documents_read(
        &DOCUMENT,
        ObjectQuery::filtered(narrowed(
            &["docs.Invoice"],
            Predicate::And(vec![
                Predicate::Between {
                    subject: FieldPath::field("title"),
                    lower: title("a"),
                    upper: title("m"),
                },
                Predicate::Match {
                    operator: StringMatch::StartsWith,
                    subject: FieldPath::field("title"),
                    pattern: "50%".to_owned(),
                    case_insensitive: None,
                },
            ]),
        )),
    );
    let (text_of, bound) = rendered(&model, &plan);
    assert!(
        text_of.contains(
            "from px.invoice t0 where t0.title between ? and ? and t0.title like ? escape ?"
        ) && text_of.contains("from px.memo t0 where 1 = 0")
            && text_of.contains("from px.receipt t0 where 1 = 0"),
        "{text_of}"
    );
    assert_eq!(bound.len(), 4, "the selected branch alone binds: {bound:?}");
}

#[test]
fn a_join_through_a_relationship_one_concrete_declares_is_read_in_that_concrete_s_branch_alone() {
    let binder_cover = || Predicate::Compare {
        operator: Comparison::Eq,
        subject: FieldPath::through(["binder", "coverId"]),
        operand: ScalarInput::Value(Value::Int64(5)),
    };
    let (model, plan) = documents_read(
        &DOCUMENT,
        ObjectQuery::filtered(narrowed(&["docs.Invoice"], binder_cover())),
    );
    let (text_of, bound) = rendered(&model, &plan);
    assert!(
        text_of.contains(
            "from px.invoice t0 left join px.folder t1 on t1.id = t0.folder_id where t1.cover_id \
             = ?"
        ) && text_of.contains("from px.memo t0 where 1 = 0")
            && text_of.contains("from px.receipt t0 where 1 = 0"),
        "{text_of}"
    );
    assert_eq!(bound, vec![Bind::Scalar(Value::Int64(5))]);
    let model = documents();
    let plan = ReadPlan::new(
        model.entity(&FOLDER).unwrap(),
        ObjectQuery::filtered(quantified(
            Quantifier::All,
            "Folder.documents",
            Some(Predicate::Or(vec![
                Predicate::Not(Box::new(narrowed(
                    &["docs.Invoice"],
                    Predicate::Constant(true),
                ))),
                narrowed(&["docs.Invoice"], binder_cover()),
            ])),
        )),
    )
    .unwrap();
    assert_eq!(
        sql(&model, &plan),
        "select t0.id, t0.cover_id, t0.labels from px.folder t0 where not (exists (select 1 from \
         px.invoice t1 left join px.folder t2 on t2.id = t1.folder_id where t1.folder_id = t0.id \
         and not (not 1 = 1 or t2.cover_id = ?) is true) or exists (select 1 from px.memo t3 \
         where t3.folder_id = t0.id and not (not 1 = 0 or 1 = 0) is true) or exists (select 1 \
         from px.receipt t4 where t4.folder_id = t0.id and not (not 1 = 0 or 1 = 0) is true))",
        "each candidate's branch joins through the relationships its own concrete declares"
    );
}

#[test]
fn a_join_s_owner_results_are_read_in_the_branch_that_reads_the_join_alone() {
    let (model, plan) = documents_read(
        &DOCUMENT,
        ObjectQuery::filtered(narrowed(
            &["docs.Invoice"],
            Predicate::Quantified {
                quantifier: Quantifier::Any,
                path: FieldPath::through(["binder", "labels"]),
                condition: Some(Box::new(Predicate::Compare {
                    operator: Comparison::Eq,
                    subject: FieldPath::element(),
                    operand: ScalarInput::Value(Value::String("tax".to_owned())),
                })),
            },
        )),
    );
    let (text_of, bound) = rendered(&model, &plan);
    assert!(
        text_of.contains(
            "from px.invoice t0 left join px.folder t1 on t1.id = t0.folder_id left join (select \
             t2.id, t2.labels @> cast(? as jsonb) q0 from px.folder t2) r0 on r0.id = t1.id where \
             coalesce(r0.q0, false)"
        ) && text_of.contains("from px.memo t0 where 1 = 0")
            && text_of.contains("from px.receipt t0 where 1 = 0"),
        "{text_of}"
    );
    assert_eq!(bound.len(), 1, "the selected branch alone binds: {bound:?}");
}

#[test]
fn a_narrowed_target_in_tables_of_their_own_is_answered_by_each_branch_of_its_subquery() {
    let model = documents();
    let condition = |operand| {
        let plan = ReadPlan::new(
            model.entity(&FOLDER).unwrap(),
            ObjectQuery::filtered(Predicate::Narrow {
                path: Some(path("Folder.cover")),
                selection: selecting(&["docs.Invoice"]),
                operand: Box::new(operand),
            }),
        )
        .unwrap();
        let (sql, binds) = rendered(&model, &plan);
        let (_, condition) = sql.split_once(" where ").unwrap();
        (condition.to_owned(), binds)
    };
    assert_eq!(
        condition(Predicate::Constant(true)),
        (
            "coalesce((select true from px.invoice t1 where t1.id = t0.cover_id union all select \
             false from px.memo t2 where t2.id = t0.cover_id union all select false from \
             px.receipt t3 where t3.id = t0.cover_id), false)"
                .to_owned(),
            Vec::new()
        )
    );
    assert_eq!(
        condition(Predicate::Compare {
            operator: Comparison::GreaterThan,
            subject: FieldPath::field("currency"),
            operand: ScalarInput::Value(Value::String("EUR".to_owned())),
        }),
        (
            "(coalesce((select array [ t1.currency > ? ] from px.invoice t1 where t1.id = \
             t0.cover_id union all select array [ false ] from px.memo t2 where t2.id = \
             t0.cover_id union all select array [ false ] from px.receipt t3 where t3.id = \
             t0.cover_id), array [ false ])) [ 1 ]"
                .to_owned(),
            vec![text("EUR")]
        ),
        "a branch outside the narrowing answers false and binds nothing"
    );
}

#[test]
fn a_capped_union_bounds_each_branch_by_the_rows_its_window_reaches() {
    let title = SortKey {
        attribute: FieldPath::field("title"),
        direction: Some(SortDirection::Descending),
        nulls: Some(NullPlacement::NullsFirst),
    };
    let bounded = |order: &str| {
        let tail = if order.is_empty() {
            " limit ?".to_owned()
        } else {
            format!(" order by {order} limit ?")
        };
        format!(
            "((select {INVOICE_CELLS}{tail}) union all (select {MEMO_CELLS}{tail}) union all \
             (select {RECEIPT_CELLS}{tail})) u"
        )
    };
    let through = "select u.id, u.title, u.folder_id, u.currency, u.amount_due, u.body, \
         u.paid_amount, u.family_variant from";
    let (model, capped) = documents_read(
        &DOCUMENT,
        ObjectQuery {
            order_by: vec![title.clone()],
            limit: Some(2),
            ..ObjectQuery::filtered(Predicate::Constant(true))
        },
    );
    assert_eq!(
        rendered(&model, &capped),
        (
            format!(
                "{through} {} order by u.title desc limit ?",
                bounded("t0.title desc")
            ),
            [2, 2, 2, 2].map(int).into()
        ),
        "each branch orders its own table and stops at the cap, which the union applies again"
    );
    let (model, limited) = documents_read(
        &DOCUMENT,
        ObjectQuery {
            limit: Some(2),
            ..ObjectQuery::filtered(Predicate::Constant(true))
        },
    );
    assert_eq!(
        sql(&model, &limited),
        format!("{through} {} limit ?", bounded("")),
        "an unordered cap bounds each branch unordered"
    );
    let (model, ordered) = documents_read(
        &DOCUMENT,
        ObjectQuery {
            order_by: vec![title.clone()],
            ..ObjectQuery::filtered(Predicate::Constant(true))
        },
    );
    assert_eq!(
        sql(&model, &ordered),
        format!(
            "{through} (select {INVOICE_CELLS} union all select {MEMO_CELLS} union all select \
             {RECEIPT_CELLS}) u order by u.title desc"
        ),
        "an uncapped union bounds no branch"
    );
    let (model, page) = documents_read(
        &DOCUMENT,
        ObjectQuery {
            order_by: vec![title],
            ..ObjectQuery::filtered(Predicate::Constant(true))
        },
    );
    let page = page.paged(2, 3).unwrap();
    assert_eq!(
        rendered(&model, &page),
        (
            format!(
                "{through} {} order by u.title desc, u.id asc limit ? offset ?",
                bounded("t0.title desc, t0.id asc")
            ),
            [6, 6, 6, 3, 3].map(int).into()
        ),
        "a page bounds each branch by its window and its offset, and skips only outside"
    );
}

#[test]
fn a_union_stream_page_seeks_in_each_branch_and_reads_the_null_tail_in_a_branch_per_table() {
    let (model, plan) = documents_read(
        &FINANCIAL,
        ObjectQuery {
            order_by: vec![sort(
                "folderId",
                SortDirection::Ascending,
                NullPlacement::NullsLast,
            )],
            ..ObjectQuery::filtered(Predicate::Constant(true))
        },
    );
    let first = plan.streamed(2).unwrap();
    let invoice = "t0.id, t0.title, t0.folder_id, t0.currency, t0.amount_due, \
         cast(null as decimal(18, 2)) paid_amount, 'Invoice' family_variant, \
         t0.folder_id parallax_seek_0, t0.id parallax_seek_1 from px.invoice t0";
    let receipt = "t0.id, t0.title, t0.folder_id, t0.currency, \
         cast(null as decimal(18, 2)) amount_due, t0.paid_amount, 'Receipt' family_variant, \
         t0.folder_id parallax_seek_0, t0.id parallax_seek_1 from px.receipt t0";
    let outer = "select u.id, u.title, u.folder_id, u.currency, u.amount_due, u.paid_amount, \
         u.family_variant, u.parallax_seek_0, u.parallax_seek_1 from";
    let bound = "order by t0.folder_id asc, t0.id asc limit ?";
    let order = "order by u.parallax_seek_0 asc, u.parallax_seek_1 asc limit ?";
    assert_eq!(
        rendered(&model, &first),
        (
            format!(
                "{outer} ((select {invoice} {bound}) union all (select {receipt} {bound})) u \
                 {order}"
            ),
            [3, 3, 3].map(int).into()
        ),
        "each branch captures and is bounded, and the union orders by the captures"
    );
    let after = first.continued(Continuation {
        delivered: 2,
        coordinate: [Value::Int64(100), Value::Int64(4)]
            .map(FetchedCell::Value)
            .into(),
    });
    let seek = "t0.folder_id >= ? and (t0.folder_id > ? or t0.folder_id is null or \
         (t0.folder_id = ? and (t0.id > ? or t0.id is null)))";
    let (text, binds) = rendered(&model, &after);
    assert_eq!(
        text,
        format!(
            "{outer} ((select {invoice} where {seek} {bound}) union all (select {receipt} \
             where {seek} {bound}) union all (select {invoice} where t0.folder_id is null \
             {bound}) union all (select {receipt} where t0.folder_id is null {bound})) u {order}"
        ),
        "each table's branch seeks, and each reads the nulls its range leaves out after them"
    );
    assert_eq!(
        binds,
        [100, 100, 100, 4, 3, 100, 100, 100, 4, 3, 3, 3, 3].map(int),
        "every branch binds its own carriers and bound, and the cap binds last"
    );
}

#[test]
fn a_union_cell_keeps_its_column_name_only_where_no_other_cell_spells_it() {
    const RECORD: EntityIdentity = EntityIdentity::new(Some("catalog"), "Record");
    let shared = |namespace, table, attribute| {
        EntityDeclaration::new(EntityIdentity::new(Some(namespace), "SharedVariant"))
            .table(Some(table))
            .attributes([AttributeDeclaration::new(
                attribute,
                NeutralType::String,
                Some(Cow::Borrowed("parallax_attr_0")),
            )
            .max_length(Some(64))])
            .inheritance(Some(Inheritance::ConcreteSubtype {
                parent: EntityReference::Exact(RECORD),
                tag_value: None,
            }))
    };
    let model = form_model(vec![
        EntityDeclaration::new(RECORD)
            .attributes([
                AttributeDeclaration::new("id", NeutralType::Int64, None)
                    .primary_key(Some(PrimaryKeyGeneration::ApplicationAssigned)),
                AttributeDeclaration::new(
                    "variantMarker",
                    NeutralType::String,
                    Some(Cow::Borrowed("family_variant")),
                )
                .max_length(Some(64)),
            ])
            .inheritance(Some(Inheritance::Root(
                InheritanceStrategy::TablePerConcreteSubtype,
            ))),
        shared("archive", "archive_shared", "archiveLabel"),
        shared("catalog", "catalog_shared", "catalogLabel"),
    ])
    .unwrap();
    let plan = ReadPlan::new(
        model.entity(&RECORD).unwrap(),
        ObjectQuery::filtered(Predicate::Constant(true)),
    )
    .unwrap();
    assert_eq!(
        sql(&model, &plan),
        "select t0.id, t0.family_variant parallax_attr_1, t0.parallax_attr_0 parallax_attr_2, \
         cast(null as varchar(64)) parallax_attr_3, 'archive.SharedVariant' family_variant \
         from px.archive_shared t0 union all select t0.id, t0.family_variant parallax_attr_1, \
         cast(null as varchar(64)) parallax_attr_2, t0.parallax_attr_0 parallax_attr_3, \
         'catalog.SharedVariant' family_variant from px.catalog_shared t0",
        "concretes sharing a local name are spelled by their canonical names"
    );
}

#[test]
fn a_branch_pads_each_cell_its_table_stores_no_column_for_with_a_null_of_the_column_s_type() {
    const SAMPLE: EntityIdentity = EntityIdentity::new(None, "Sample");
    let typed = [
        ("flag", NeutralType::Boolean, None),
        ("small", NeutralType::Int32, None),
        ("large", NeutralType::Int64, None),
        ("single", NeutralType::Float32, None),
        ("double", NeutralType::Float64, None),
        ("bounded", NeutralType::String, Some(8)),
        ("unbounded", NeutralType::String, None),
        ("blob", NeutralType::Bytes, None),
        ("day", NeutralType::Date, None),
        ("clock", NeutralType::Time, None),
        ("instant", NeutralType::Timestamp, None),
        ("token", NeutralType::Uuid, None),
    ];
    let concrete = |name, table, attributes: Vec<AttributeDeclaration>| {
        EntityDeclaration::new(EntityIdentity::new(None, name))
            .table(Some(table))
            .attributes(attributes)
            .inheritance(Some(Inheritance::ConcreteSubtype {
                parent: EntityReference::Exact(SAMPLE),
                tag_value: None,
            }))
    };
    let model = form_model(vec![
        EntityDeclaration::new(SAMPLE)
            .attributes([AttributeDeclaration::new("id", NeutralType::Int64, None)
                .primary_key(Some(PrimaryKeyGeneration::ApplicationAssigned))])
            .inheritance(Some(Inheritance::Root(
                InheritanceStrategy::TablePerConcreteSubtype,
            ))),
        concrete(
            "Full",
            "full",
            typed
                .iter()
                .map(|&(name, neutral_type, length)| {
                    AttributeDeclaration::new(name, neutral_type, None).max_length(length)
                })
                .collect(),
        ),
        concrete("Bare", "bare", Vec::new()),
    ])
    .unwrap();
    let plan = ReadPlan::new(
        model.entity(&SAMPLE).unwrap(),
        ObjectQuery::filtered(Predicate::Constant(true)),
    )
    .unwrap();
    let text = sql(&model, &plan);
    let bare = &text[..text.find(" union all ").unwrap()];
    assert_eq!(
        bare,
        "select t0.id, cast(null as boolean) flag, cast(null as int) small, \
         cast(null as bigint) large, cast(null as real) single, \
         cast(null as double precision) double, cast(null as varchar(8)) bounded, \
         cast(null as text) unbounded, cast(null as bytea) blob, cast(null as date) day, \
         cast(null as time) clock, cast(null as timestamptz) instant, \
         cast(null as uuid) token, 'Bare' family_variant from px.bare t0"
    );
}

const VESSEL: EntityIdentity = EntityIdentity::new(Some("fleet"), "Vessel");
const HARBOR: EntityIdentity = EntityIdentity::new(Some("fleet"), "Harbor");

/// An unversioned family of barges and ferries in tables of their own,
/// storing the same keys, and the harbors holding them.
fn vessels() -> DomainModel {
    let name = || AttributeDeclaration::new("name", NeutralType::String, None).max_length(Some(32));
    let id = || {
        AttributeDeclaration::new("id", NeutralType::Int64, None)
            .primary_key(Some(PrimaryKeyGeneration::ApplicationAssigned))
    };
    let concrete = |entity, table, attribute| {
        EntityDeclaration::new(EntityIdentity::new(Some("fleet"), entity))
            .table(Some(table))
            .attributes([
                AttributeDeclaration::new(attribute, NeutralType::Int32, None).nullable(true),
            ])
            .inheritance(Some(Inheritance::ConcreteSubtype {
                parent: EntityReference::Exact(VESSEL),
                tag_value: None,
            }))
    };
    form_model(vec![
        EntityDeclaration::new(HARBOR)
            .table(Some("harbor"))
            .attributes([id(), name()])
            .relationships([RelationshipDeclaration::defining(
                "vessels",
                RelationshipCardinality::OneToMany,
                "id",
                EntityReference::Exact(VESSEL),
                "harborId",
                false,
            )]),
        EntityDeclaration::new(VESSEL)
            .attributes([
                id(),
                name(),
                AttributeDeclaration::new("harborId", NeutralType::Int64, None).nullable(true),
            ])
            .inheritance(Some(Inheritance::Root(
                InheritanceStrategy::TablePerConcreteSubtype,
            ))),
        concrete("Barge", "vessel_barge", "cargoTons"),
        concrete("Ferry", "vessel_ferry", "seats"),
    ])
    .unwrap()
}

fn vessels_read(query: ObjectQuery) -> (DomainModel, ReadPlan) {
    let model = vessels();
    let plan = ReadPlan::new(model.entity(&VESSEL).unwrap(), query).unwrap();
    (model, plan)
}

fn by_name() -> SortKey {
    SortKey {
        attribute: FieldPath::field("name"),
        direction: Some(SortDirection::Ascending),
        nulls: Some(NullPlacement::NullsLast),
    }
}

/// A vessel branch's select up to its `from`.
fn vessel_cells(variant: &str) -> &'static str {
    match variant {
        "Barge" => {
            "select t0.id, t0.name, t0.harbor_id, t0.cargo_tons, cast(null as int) seats, \
             'Barge' family_variant from"
        }
        _ => {
            "select t0.id, t0.name, t0.harbor_id, cast(null as int) cargo_tons, t0.seats, \
             'Ferry' family_variant from"
        }
    }
}

const VESSEL_THROUGH: &str =
    "select u.id, u.name, u.harbor_id, u.cargo_tons, u.seats, u.family_variant";

/// The join-back branches of a capped locking read of vessels, each in its
/// enclosure.
fn vessel_join_back() -> String {
    let branch = |index, variant, table| {
        format!(
            "select * from ({} p join px.{table} t0 on p.id = t0.id and p.family_variant = \
             '{variant}' for share of t0) p{index}",
            vessel_cells(variant)
        )
    };
    format!(
        "{} union all {}",
        branch(1, "Barge", "vessel_barge"),
        branch(2, "Ferry", "vessel_ferry")
    )
}

fn int(value: i64) -> Bind {
    Bind::Scalar(Value::Int64(value))
}

#[test]
fn an_uncapped_locking_union_locks_each_branch_inside_an_enclosure_of_its_own() {
    let (model, below) = vessels_read(ObjectQuery::filtered(Predicate::Compare {
        operator: Comparison::LessThan,
        subject: FieldPath::field("id"),
        operand: ScalarInput::Value(Value::Int64(3)),
    }));
    let enclosed = format!(
        "select * from ({} px.vessel_barge t0 where t0.id < ? for share of t0) p1 union all \
         select * from ({} px.vessel_ferry t0 where t0.id < ? for share of t0) p2",
        vessel_cells("Barge"),
        vessel_cells("Ferry")
    );
    assert_eq!(
        locked(&model, &below),
        (enclosed, vec![int(3), int(3)]),
        "each branch keeps its condition and locks the rows it returns"
    );
    let (model, ordered) = vessels_read(ObjectQuery {
        order_by: vec![SortKey {
            direction: Some(SortDirection::Descending),
            ..by_name()
        }],
        ..ObjectQuery::filtered(Predicate::Constant(true))
    });
    assert_eq!(
        locked(&model, &ordered),
        (
            format!(
                "{VESSEL_THROUGH} from (select * from ({} px.vessel_barge t0 for share of t0) p1 \
                 union all select * from ({} px.vessel_ferry t0 for share of t0) p2) u \
                 order by u.name desc",
                vessel_cells("Barge"),
                vessel_cells("Ferry")
            ),
            vec![]
        ),
        "an ordered read orders the enclosed branches outside them"
    );
}

#[test]
fn a_capped_locking_union_joins_its_unlocked_candidates_back_to_each_table() {
    let bounded = |tail: &str| {
        format!(
            "({} px.vessel_barge t0{tail}) union all ({} px.vessel_ferry t0{tail})",
            vessel_cells("Barge"),
            vessel_cells("Ferry")
        )
    };
    let (model, capped) = vessels_read(ObjectQuery {
        order_by: vec![by_name()],
        limit: Some(3),
        ..ObjectQuery::filtered(Predicate::Constant(true))
    });
    assert_eq!(
        locked(&model, &capped),
        (
            format!(
                "with p as (select u.id, u.family_variant from ({}) u order by u.name asc \
                 limit ?) {VESSEL_THROUGH} from ({}) u order by u.name asc",
                bounded(" order by t0.name asc limit ?"),
                vessel_join_back()
            ),
            vec![int(3), int(3), int(3)]
        ),
        "the cap selects candidate keys unlocked, and each table locks only the rows it matches"
    );
    let (model, page) = vessels_read(ObjectQuery {
        order_by: vec![by_name()],
        ..ObjectQuery::filtered(Predicate::Constant(true))
    });
    let page = page.paged(1, 1).unwrap();
    assert_eq!(
        locked(&model, &page),
        (
            format!(
                "with p as (select u.id, u.family_variant from ({}) u order by u.name asc, \
                 u.id asc limit ? offset ?) {VESSEL_THROUGH} from ({}) u order by u.name asc, \
                 u.id asc",
                bounded(" order by t0.name asc, t0.id asc limit ?"),
                vessel_join_back()
            ),
            vec![int(3), int(3), int(2), int(1)]
        ),
        "an offset page skips rows only in its candidate relation"
    );
    let (model, unordered) = vessels_read(ObjectQuery {
        limit: Some(2),
        ..ObjectQuery::filtered(Predicate::Constant(true))
    });
    assert_eq!(
        locked(&model, &unordered).0,
        format!(
            "with p as (select u.id, u.family_variant from ({}) u limit ?) {}",
            bounded(" limit ?"),
            vessel_join_back()
        ),
        "an unordered cap leaves the join-back branches bare"
    );
}

#[test]
fn a_locking_union_stream_page_seeks_in_each_candidate_branch_and_captures_over_the_locked_rows() {
    let captured = |variant| {
        vessel_cells(variant).replace(
            "family_variant from",
            "family_variant, t0.name parallax_seek_0, t0.id parallax_seek_1 from",
        )
    };
    let bound = "order by t0.name asc, t0.id asc limit ?";
    let run = |condition: &str| {
        format!(
            "({} px.vessel_barge t0{condition} {bound}) union all ({} px.vessel_ferry \
             t0{condition} {bound})",
            captured("Barge"),
            captured("Ferry")
        )
    };
    let order = "order by u.parallax_seek_0 asc, u.parallax_seek_1 asc";
    let join_back = |index, variant, table| {
        format!(
            "select * from ({} p join px.{table} t0 on p.id = t0.id and p.family_variant = \
             '{variant}' for share of t0) p{index}",
            captured(variant)
        )
    };
    let body = format!(
        "{VESSEL_THROUGH}, u.parallax_seek_0, u.parallax_seek_1 from ({} union all {}) u {order}",
        join_back(1, "Barge", "vessel_barge"),
        join_back(2, "Ferry", "vessel_ferry")
    );
    let (model, plan) = vessels_read(ObjectQuery {
        order_by: vec![by_name()],
        ..ObjectQuery::filtered(Predicate::Constant(true))
    });
    let first = plan.streamed(3).unwrap();
    assert_eq!(
        locked(&model, &first),
        (
            format!(
                "with p as (select u.id, u.family_variant from ({}) u {order} limit ?) {body}",
                run("")
            ),
            vec![int(4), int(4), int(4)]
        ),
        "the candidates are the unlocked page, and each join-back branch captures from the \
         row it locks"
    );
    let after = first.continued(Continuation {
        delivered: 3,
        coordinate: [Value::String("Cleo".into()), Value::Int64(2)]
            .map(FetchedCell::Value)
            .into(),
    });
    let seek = " where t0.name >= ? and (t0.name > ? or t0.name is null or \
         (t0.name = ? and (t0.id > ? or t0.id is null)))";
    let cleo = || text("Cleo");
    let branch = vec![cleo(), cleo(), cleo(), int(2), int(4)];
    assert_eq!(
        locked(&model, &after),
        (
            format!(
                "with p as (select u.id, u.family_variant from ({} union all {}) u {order} \
                 limit ?) {body}",
                run(seek),
                run(" where t0.name is null")
            ),
            [branch.clone(), branch, vec![int(4), int(4), int(4)]].concat()
        ),
        "each candidate branch seeks its own table, a second run reads the nulls the range \
         leaves out, and one branch per table locks the rows they keep"
    );
    let (model, descending) = vessels_read(ObjectQuery {
        order_by: vec![SortKey {
            direction: Some(SortDirection::Descending),
            ..by_name()
        }],
        ..ObjectQuery::filtered(Predicate::Constant(true))
    });
    let after = descending.streamed(3).unwrap().continued(Continuation {
        delivered: 3,
        coordinate: [Value::String("Dot".into()), Value::Int64(5)]
            .map(FetchedCell::Value)
            .into(),
    });
    let (sql, binds) = locked(&model, &after);
    let candidates = &sql[..sql.find(") select u.id, u.name").unwrap()];
    assert_eq!(
        (
            candidates.matches(" union all ").count(),
            candidates.matches("where t0.name <= ?").count(),
            binds.len()
        ),
        (1, 2, 11),
        "a seek of one part reads one run of branches, each seeking its own table: {sql}"
    );
}

#[test]
fn a_locking_include_over_tables_of_their_own_locks_each_branch_of_its_union() {
    let model = vessels();
    let plan = ReadPlan::new(
        model.entity(&HARBOR).unwrap(),
        ObjectQuery {
            includes: vec![IncludePath {
                applies_to: None,
                segments: vec![IncludeSegment {
                    relationship: FieldPath::field("vessels"),
                    narrow_to: None,
                }],
            }],
            ..ObjectQuery::filtered(Predicate::Constant(true))
        },
    )
    .unwrap();
    let binding = DatabaseBinding::new(
        &Dialect::POSTGRES,
        "schema",
        Some(DatabaseLocation::new(vec!["px".to_owned()])),
        [],
        [],
        [],
    );
    let resolved = resolve(&binding, &model).unwrap();
    let request = plan.fetch(1).request.as_ref().unwrap();
    let template = StatementCache::new(NonZeroUsize::MIN).template(
        &StatementShape::fetch(request, crate::sql::Window::Whole, ReadLock::Shared),
        &model,
        &resolved,
    );
    let keys = [Value::Int64(10), Value::Int64(11)];
    let inputs = ReadInputs {
        plan: &plan,
        parent_keys: &keys,
    };
    let membership = "t0.harbor_id = any(cast(? as bigint[]))";
    assert_eq!(
        (
            template.sql().to_string(),
            crate::sql::binds(template.read_placeholders(), &inputs)
        ),
        (
            format!(
                "select * from ({} px.vessel_barge t0 where {membership} for share of t0) p1 \
                 union all select * from ({} px.vessel_ferry t0 where {membership} for share of \
                 t0) p2",
                vessel_cells("Barge"),
                vessel_cells("Ferry")
            ),
            vec![Bind::Array(NeutralType::Int64, keys.to_vec()); 2]
        ),
        "every branch matches the gathered keys and locks the rows it returns"
    );
}

#[test]
fn a_family_read_answers_each_concrete_s_stored_row_in_its_result_cells() {
    let named = |column: &crate::Column| Value::String(column.name().to_owned());
    let text = |name: &str| Value::String(name.to_owned());
    let model = vessels();
    let vessel = model.entity(&VESSEL).unwrap();
    let barge = model
        .entity(&EntityIdentity::new(Some("fleet"), "Barge"))
        .unwrap();
    let ferry = model
        .entity(&EntityIdentity::new(Some("fleet"), "Ferry"))
        .unwrap();
    let every: Vec<_> = vessel.concretes().collect();
    assert_eq!(
        vessel.read_cells(&every, barge, named),
        [
            text("id"),
            text("name"),
            text("harbor_id"),
            text("cargo_tons"),
            Value::Null,
            text("Barge")
        ],
        "a union reads null where the table stores no column, then the variant spelling"
    );
    assert_eq!(
        vessel.read_cells(&[ferry], ferry, named),
        ["id", "name", "harbor_id", "seats"].map(text),
        "a read narrowed to one concrete reads its table alone"
    );
    assert_eq!(
        vessel.read_cells(&[ferry], barge, named),
        [],
        "a concrete the narrowing leaves out answers no cell"
    );
    assert_eq!(
        vessel.read_cells(&[], barge, named),
        [],
        "a read selecting no concrete answers no cell"
    );
    assert_eq!(
        barge.read_cells(&[barge], barge, named),
        ["id", "name", "harbor_id", "cargo_tons"].map(text),
        "a concrete's own read is its table's"
    );
    let harbor = model.entity(&HARBOR).unwrap();
    assert_eq!(
        harbor.read_cells(&[harbor], barge, named),
        [],
        "a read that selects no such concrete answers no cell"
    );
    let model = billing();
    let card = model
        .entity(&EntityIdentity::new(Some("billing"), "CardPayment"))
        .unwrap();
    let payment = model.entity(&PAYMENT).unwrap();
    let every: Vec<_> = payment.concretes().collect();
    assert_eq!(
        payment.read_cells(&every, card, named),
        [
            text("id"),
            text("card"),
            text("amount"),
            text("gateway"),
            text("till"),
            text("network"),
            text("tendered"),
            text("provider")
        ],
        "a shared table's abstract read carries the concrete's tag in its tag cell"
    );
}
