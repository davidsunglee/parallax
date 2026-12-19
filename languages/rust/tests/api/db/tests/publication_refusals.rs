//! What a Serving Model refuses to publish, in which order, and the facts
//! each refusal carries, while a root keeps serving the selection held.

mod common;

use common::adapter;
use parallax::prelude::*;
use parallax::{
    BreakingChange, Database, DomainModel, EntityIdentity, ErrorKind, ScopedDatabase, ServingModel,
    Wire, prepare_model,
};
use parallax_descriptor::from_yaml;
use parallax_fixture_db::{PINNED_POSTGRES, TestDatabase, provisioner};
use parallax_postgres::{PostgresBinding, PostgresSequence, PostgresTable};

/// A model of `entities`, each a name, the type of its key, and the key
/// sequence handing its keys out, as a descriptor states one.
fn model(entities: &[(&str, &str, &str)]) -> DomainModel {
    let entities = entities
        .iter()
        .map(|(name, key_type, sequence)| {
            format!(
                "  - name: {name}\n    table: {table}\n    attributes:\n      \
                 - {{name: id, type: {key_type}, primaryKey: true, \
                 pkGeneration: {{strategy: key-sequence, {sequence}}}}}\n",
                table = name.to_lowercase()
            )
        })
        .collect::<Vec<_>>()
        .concat();
    from_yaml(&format!("entities:\n{entities}")).unwrap()
}

/// Alpha keyed by `ids`, Gamma by `kid_ids` and Beta by `zeta_ids`.
fn earlier() -> DomainModel {
    model(&[
        ("Alpha", "int64", "name: ids, batchSize: 10"),
        ("Beta", "int64", "name: zeta_ids, batchSize: 10"),
        ("Gamma", "int64", "name: kid_ids"),
    ])
}

fn binding() -> PostgresBinding {
    PostgresBinding::default().default_schema("px")
}

/// A database holding the earlier model's tables, a Serving Model holding
/// it as `a`, and a root serving it.
async fn serving() -> (TestDatabase, ServingModel<DomainModel>, ScopedDatabase) {
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    database.create_tables(&earlier(), binding()).await;
    let serving = ServingModel::new(prepare_model(earlier(), binding(), "a").unwrap());
    let root = Database::connect_serving_model(adapter(&database), &serving)
        .await
        .unwrap()
        .using_database_login();
    (database, serving, root)
}

/// The edition `root`'s next read adopts.
async fn served(root: &ScopedDatabase) -> String {
    root.find(Wire::query("Alpha"))
        .await
        .unwrap()
        .edition()
        .to_string()
}

/// Every change in a candidate that moves Alpha's table to another schema
/// and Beta's to another name, moves `zeta_ids` to another schema and
/// doubles its batch, steps `ids` by two and narrows Gamma's key to 32 bits.
fn breaking() -> parallax::ModelSelection<DomainModel> {
    let candidate = model(&[
        (
            "Alpha",
            "int64",
            "name: ids, batchSize: 10, incrementSize: 2",
        ),
        ("Beta", "int64", "name: zeta_ids, batchSize: 20"),
        ("Gamma", "int32", "name: kid_ids"),
    ]);
    let moved = binding()
        .entity(
            EntityIdentity::new(None, "Alpha"),
            PostgresTable::default().schema("moved"),
        )
        .entity(
            EntityIdentity::new(None, "Beta"),
            PostgresTable::default().name("beta_v2"),
        )
        .sequence("zeta_ids", PostgresSequence::default().schema("moved"));
    prepare_model(candidate, moved, "b").unwrap()
}

/// A change spelled as its kind, its subject, and the facts that differ.
fn spelled(change: &BreakingChange) -> String {
    let physical = |qualifier: &[String], name: &str| format!("{}.{name}", qualifier.join("."));
    match change {
        BreakingChange::TableRelocated(change) => format!(
            "table {} {} -> {}",
            change.owner(),
            physical(change.earlier().qualifier(), change.earlier().name()),
            physical(change.later().qualifier(), change.later().name())
        ),
        BreakingChange::SequenceRelocated(change) => format!(
            "sequence {} {} -> {}",
            change.allocator(),
            physical(change.earlier().qualifier(), change.earlier().name()),
            physical(change.later().qualifier(), change.later().name())
        ),
        BreakingChange::AllocatorSettingsChanged(change) => {
            let settings = |sequence: &parallax::ResolvedSequence| {
                format!(
                    "{}x{} {:?}",
                    sequence.declared().batch_size(),
                    sequence.declared().increment_size(),
                    sequence.key_range()
                )
            };
            format!(
                "settings {} {} -> {}",
                change.allocator(),
                settings(change.earlier()),
                settings(change.later())
            )
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_candidate_moving_or_reallocating_what_both_place_is_refused_naming_each_change_in_order()
{
    let (_database, serving, root) = serving().await;
    let refused = serving.publish(breaking(), &serving.current()).unwrap_err();
    assert_eq!(
        (refused.kind(), refused.code(), refused.edition()),
        (
            ErrorKind::Usage,
            "publication-breaking-change-refused",
            None
        )
    );
    let int64 = format!("{:?}", i64::MIN..=i64::MAX);
    let int32 = format!("{:?}", i64::from(i32::MIN)..=i64::from(i32::MAX));
    assert_eq!(
        refused
            .as_breaking_changes()
            .unwrap()
            .iter()
            .map(spelled)
            .collect::<Vec<_>>(),
        [
            "table Alpha px.alpha -> moved.alpha".to_owned(),
            "table Beta px.beta -> px.beta_v2".to_owned(),
            format!("settings ids 10x1 {int64} -> 10x2 {int64}"),
            format!("settings kid_ids 100x1 {int64} -> 100x1 {int32}"),
            "sequence zeta_ids px.zeta_ids -> moved.zeta_ids".to_owned(),
            format!("settings zeta_ids 10x1 {int64} -> 20x1 {int64}"),
        ]
    );
    assert_eq!(refused.as_publication_conflict(), None);
    assert_eq!(serving.current().edition(), "a");
    assert_eq!(served(&root).await, "a");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_added_or_removed_owner_or_allocator_and_a_new_initial_value_publish() {
    let (database, serving, root) = serving().await;
    let grown = model(&[
        (
            "Alpha",
            "int64",
            "name: ids, batchSize: 10, initialValue: 50",
        ),
        ("Delta", "int64", "name: delta_ids"),
        ("Gamma", "int64", "name: kid_ids"),
    ]);
    database
        .query("create table px.delta (id bigint primary key)")
        .await;
    serving
        .publish(
            prepare_model(grown, binding(), "b").unwrap(),
            &serving.current(),
        )
        .unwrap();
    assert_eq!(served(&root).await, "b");
    assert!(root.find(Wire::query("Delta")).await.unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_breaking_change_is_refused_before_the_publication_is_found_stale() {
    let (_database, serving, root) = serving().await;
    let a = serving.current();
    serving
        .publish(prepare_model(earlier(), binding(), "b").unwrap(), &a)
        .unwrap();
    let refused = serving.publish(breaking(), &a).unwrap_err();
    assert_eq!(refused.code(), "publication-breaking-change-refused");
    assert_eq!(served(&root).await, "b");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_publication_expecting_another_selection_than_the_one_held_is_stale_whatever_its_edition()
{
    let (_database, serving, root) = serving().await;
    let alike = prepare_model(earlier(), binding(), "a").unwrap();
    let refused = serving
        .publish(prepare_model(earlier(), binding(), "c").unwrap(), &alike)
        .unwrap_err();
    let conflict = refused.as_publication_conflict().unwrap();
    assert_eq!(
        (
            refused.kind(),
            refused.code(),
            conflict.expected().as_str(),
            conflict.held().as_str(),
            refused.as_breaking_changes()
        ),
        (ErrorKind::Conflict, "publication-conflict", "a", "a", None),
        "a selection prepared alike under the held edition is still another selection"
    );
    assert_eq!(served(&root).await, "a");
    serving
        .publish(
            prepare_model(earlier(), binding(), "c").unwrap(),
            &serving.current(),
        )
        .unwrap();
    assert_eq!(served(&root).await, "c");
}
