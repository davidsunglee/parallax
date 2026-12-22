//! A flush's Write Groups under immediate foreign keys: writes sent in the
//! order they were authored, batched only where no write must follow
//! another, so an authored order the database accepts stays accepted and
//! one it refuses stays refused.

mod common;

use common::{AppError, adapter, app_failure, binding, locked, log_writes, logged_writes};
use parallax::prelude::*;
use parallax::{Database, ErrorKind, ScopedDatabase};
use parallax_fixture_db::{PINNED_POSTGRES, TestDatabase, provisioner};

/// An entity whose rows reference an owner's and carry a unique code.
#[derive(Entity, Debug, Clone)]
#[parallax(table = "wg_badge")]
#[parallax(reverse_of(owner: Owner.badges))]
#[parallax(index("wg_badge_code", attributes(code), unique))]
pub struct Badge {
    #[parallax(primary_key)]
    pub id: i64,
    pub owner_id: i64,
    pub code: String,
}

#[derive(Entity, Debug, Clone)]
#[parallax(table = "wg_owner")]
#[parallax(one_to_many(badges: Badge, join(id = owner_id)))]
#[parallax(one_to_one(profile: Profile, join(id = id), dependent))]
pub struct Owner {
    #[parallax(primary_key)]
    pub id: i64,
    pub name: String,
}

/// An owner's dependent profile, sharing its key.
#[derive(Entity, Debug, Clone)]
#[parallax(table = "wg_profile")]
pub struct Profile {
    #[parallax(primary_key)]
    pub id: i64,
    pub bio: String,
}

/// An order whose row may name one of its items as current, which no other
/// order's names, while each item references its order.
#[derive(Entity, Debug, Clone)]
#[parallax(table = "wg_order")]
#[parallax(many_to_one(current_item: Item, join(current_item_id = id)))]
#[parallax(index("wg_order_current_item", attributes(current_item_id), unique))]
pub struct Order {
    #[parallax(primary_key)]
    pub id: i64,
    pub current_item_id: Option<i64>,
}

#[derive(Entity, Debug, Clone)]
#[parallax(table = "wg_item")]
#[parallax(many_to_one(order: Order, join(order_id = id)))]
pub struct Item {
    #[parallax(primary_key)]
    pub id: i64,
    pub order_id: i64,
}

/// A versioned entity carrying a unique code.
#[derive(Entity, Debug, Clone)]
#[parallax(table = "wg_tag", optimistic_locking(version: i32))]
#[parallax(index("wg_tag_code", attributes(code), unique))]
pub struct Tag {
    #[parallax(primary_key)]
    pub id: i64,
    pub code: String,
}

fn model() -> TypedModel {
    TypedModel::builder()
        .entity::<Badge>()
        .entity::<Owner>()
        .entity::<Profile>()
        .entity::<Order>()
        .entity::<Item>()
        .entity::<Tag>()
        .build()
        .unwrap()
}

/// A database whose badges reference their owner, profiles their owner,
/// orders their current item and items their order, each through an
/// immediate foreign key. It holds owner 1 with badges `a` and `b`, orders
/// 1 and 2 with items 10 and 20 and no current item, and tags 1 and 2 coded
/// `a` and `b` one advance short of their version's maximum, and logs every
/// write but a tag's.
async fn database() -> (TestDatabase, ScopedDatabase) {
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    database
        .create_tables(model().domain_model(), binding())
        .await;
    database
        .query(
            "create extension if not exists pgrowlocks; \
             alter table px.wg_badge add foreign key (owner_id) references px.wg_owner (id); \
             alter table px.wg_profile add foreign key (id) references px.wg_owner (id); \
             alter table px.wg_order add foreign key (current_item_id) references px.wg_item (id); \
             alter table px.wg_item add foreign key (order_id) references px.wg_order (id); \
             insert into px.wg_owner (id, name) values (1, 'ada'); \
             insert into px.wg_badge (id, owner_id, code) values (10, 1, 'a'), (11, 1, 'b'); \
             insert into px.wg_order (id, current_item_id) values (1, null), (2, null); \
             insert into px.wg_item (id, order_id) values (10, 1), (20, 2); \
             insert into px.wg_tag (id, code, version) values \
             (1, 'a', 2147483646), (2, 'b', 2147483646)",
        )
        .await;
    for table in ["wg_owner", "wg_badge", "wg_profile", "wg_order", "wg_item"] {
        log_writes(&database, &format!("px.{table}")).await;
    }
    let db = Database::connect(adapter(&database), model(), binding())
        .await
        .unwrap()
        .using_database_login();
    (database, db)
}

/// Each stored row of `table` as its cells joined by spaces, a null as
/// `null`, in key order.
async fn rows(database: &TestDatabase, table: &str) -> Vec<String> {
    common::stored_rows(database, &format!("select * from px.{table} order by id")).await
}

fn owner(id: i64, name: &str) -> Owner {
    Owner {
        id,
        name: name.to_owned(),
    }
}

const DATABASE: ErrorKind = ErrorKind::Database;

fn badge(id: i64, owner_id: i64, code: &str) -> Badge {
    Badge {
        id,
        owner_id,
        code: code.to_owned(),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_referenced_row_authored_first_is_inserted_first_and_deleted_after_its_referrers() {
    let (database, db) = database().await;
    db.transact(async |tx| {
        tx.insert(owner(2, "grace")).await?;
        tx.insert(badge(20, 2, "c")).await?;
        tx.insert(badge(21, 2, "d")).await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    db.transact(async |tx| {
        let owner = tx.find(Owner::filter(|o| o.id.eq(2))).one().await?;
        let badges = tx.find(Badge::filter(|b| b.owner_id.eq(2))).await?;
        for badge in &badges {
            tx.delete(&badge).await?;
        }
        tx.delete(&owner).await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(
        logged_writes(&database).await,
        [
            "insert into px.wg_owner(id, name) values ($1, $2)",
            "insert into px.wg_badge(id, owner_id, code) select * from unnest(cast($1 as \
             bigint[]), cast($2 as bigint[]), cast($3 as text[]))",
            "delete from px.wg_badge where id = any(cast($1 as bigint[]))",
            "delete from px.wg_owner where id = $1",
        ]
    );
    assert_eq!(rows(&database, "wg_owner").await, ["1 ada"]);
    assert_eq!(rows(&database, "wg_badge").await, ["10 1 a", "11 1 b"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_referencing_row_authored_before_its_target_is_refused_by_the_database() {
    let (database, db) = database().await;
    let result = db
        .transact(async |tx| {
            tx.insert(badge(20, 2, "c")).await?;
            tx.insert(owner(2, "grace")).await?;
            Ok::<_, AppError>(())
        })
        .await;
    assert_eq!(app_failure(result), (DATABASE, "database-statement-failed"));
    assert_eq!(rows(&database, "wg_owner").await, ["1 ada"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_referenced_row_deleted_before_its_referrers_is_refused_by_the_database() {
    let (database, db) = database().await;
    let result = db
        .transact(async |tx| {
            let owner = tx.find(Owner::filter(|o| o.id.eq(1))).one().await?;
            let badges = tx.find(Badge::all()).await?;
            tx.delete(&owner).await?;
            for badge in &badges {
                tx.delete(&badge).await?;
            }
            Ok::<_, AppError>(())
        })
        .await;
    assert_eq!(app_failure(result), (DATABASE, "database-statement-failed"));
    assert_eq!(rows(&database, "wg_badge").await, ["10 1 a", "11 1 b"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_insertion_authorized_reference_to_a_later_insertion_is_assigned_after_it() {
    let (database, db) = database().await;
    db.transact(async |tx| {
        let order = tx
            .insert(Order {
                id: 3,
                current_item_id: None,
            })
            .await?;
        tx.insert(Item {
            id: 30,
            order_id: 3,
        })
        .await?;
        tx.amend(order.edit(|o| o.current_item_id.set(Some(30))))
            .await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(
        logged_writes(&database).await,
        [
            "insert into px.wg_order(id, current_item_id) values ($1, $2)",
            "insert into px.wg_item(id, order_id) values ($1, $2)",
            "update px.wg_order set current_item_id = $1 where id = $2",
        ]
    );
    assert_eq!(
        rows(&database, "wg_order").await,
        ["1 null", "2 null", "3 30"]
    );
    assert_eq!(rows(&database, "wg_item").await, ["10 1", "20 2", "30 3"]);
}

/// Names an interim item order 1's current one before replacing and
/// deleting it in one transaction, first moving it to a new order 3 by an
/// edit kept apart from its insertion where `moved`.
async fn replace_current_item_through_an_interim_item(moved: bool) -> TestDatabase {
    let (database, db) = database().await;
    db.transact(async |tx| {
        let orders = tx.find(Order::all().order_by(|o| o.id.asc())).await?;
        let items = tx.find(Item::all().order_by(|i| i.id.asc())).await?;
        let (order, stored) = (orders.get(0).unwrap(), items.get(0).unwrap());
        let interim = tx
            .insert(Item {
                id: 30,
                order_id: 1,
            })
            .await?;
        tx.amend(order.edit(|o| o.current_item_id.set(Some(30))))
            .await?;
        tx.delete(&stored).await?;
        tx.insert(Item {
            id: 40,
            order_id: 1,
        })
        .await?;
        tx.amend(order.edit(|o| o.current_item_id.set(Some(40))))
            .await?;
        if moved {
            tx.insert(Order {
                id: 3,
                current_item_id: None,
            })
            .await?;
            tx.amend(interim.edit(|i| i.order_id.set(3))).await?;
        }
        tx.delete(&interim).await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    database
}

#[tokio::test(flavor = "multi_thread")]
async fn deleting_an_insertion_a_later_write_follows_keeps_both_and_commits() {
    let database = replace_current_item_through_an_interim_item(false).await;
    assert_eq!(rows(&database, "wg_order").await, ["1 40", "2 null"]);
    assert_eq!(rows(&database, "wg_item").await, ["20 2", "40 1"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn deleting_a_followed_insertion_joins_its_edit_kept_apart_and_commits() {
    let database = replace_current_item_through_an_interim_item(true).await;
    assert_eq!(
        rows(&database, "wg_order").await,
        ["1 40", "2 null", "3 null"]
    );
    assert_eq!(rows(&database, "wg_item").await, ["20 2", "40 1"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn alternating_deletions_of_mutually_referencing_rows_each_take_a_statement() {
    let (database, db) = database().await;
    db.transact(async |tx| {
        let orders = tx.find(Order::all().order_by(|o| o.id.asc())).await?;
        let items = tx.find(Item::all().order_by(|i| i.id.asc())).await?;
        for (item, order) in items.iter().zip(orders.iter()) {
            tx.delete(&item).await?;
            tx.delete(&order).await?;
        }
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    let item = "delete from px.wg_item where id = $1";
    let order = "delete from px.wg_order where id = $1";
    assert_eq!(
        logged_writes(&database).await,
        [item, order, item, order],
        "each order's deletion may remove a reference the next item's deletion follows, \
         though every order's current item is null"
    );
    assert_eq!(rows(&database, "wg_order").await, Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn deletions_of_mutually_referencing_rows_one_entity_at_a_time_group() {
    let (database, db) = database().await;
    db.transact(async |tx| {
        let items = tx.find(Item::all()).await?;
        for item in &items {
            tx.delete(&item).await?;
        }
        let orders = tx.find(Order::all()).await?;
        for order in &orders {
            tx.delete(&order).await?;
        }
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(
        logged_writes(&database).await,
        [
            "delete from px.wg_item where id = any(cast($1 as bigint[]))",
            "delete from px.wg_order where id = any(cast($1 as bigint[]))",
        ]
    );
    assert_eq!(rows(&database, "wg_item").await, Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn alternating_writes_of_owners_and_their_dependent_profiles_group_by_entity() {
    let (database, db) = database().await;
    let profile = |id| Profile {
        id,
        bio: format!("bio {id}"),
    };
    db.transact(async |tx| {
        for id in [2, 3] {
            tx.insert(owner(id, "grace")).await?;
            tx.insert(profile(id)).await?;
        }
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    db.transact(async |tx| {
        let owners = tx
            .find(Owner::filter(|o| o.id.ne(1)).order_by(|o| o.id.asc()))
            .await?;
        let profiles = tx.find(Profile::all().order_by(|p| p.id.asc())).await?;
        for (profile, owner) in profiles.iter().zip(owners.iter()) {
            tx.delete(&profile).await?;
            tx.delete(&owner).await?;
        }
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(
        logged_writes(&database).await,
        [
            "insert into px.wg_owner(id, name) select * from unnest(cast($1 as bigint[]), \
             cast($2 as text[]))",
            "insert into px.wg_profile(id, bio) select * from unnest(cast($1 as bigint[]), \
             cast($2 as text[]))",
            "delete from px.wg_profile where id = any(cast($1 as bigint[]))",
            "delete from px.wg_owner where id = any(cast($1 as bigint[]))",
        ],
        "a profile holds the reference its owner's deletion follows, and an owner holds none"
    );
    assert_eq!(rows(&database, "wg_owner").await, ["1 ada"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_later_stage_s_exhausted_version_dooms_the_attempt_its_earlier_stage_wrote_in() {
    let (database, db) = database().await;
    let result = db
        .transact(async |tx| {
            let tags = tx.find(Tag::all().order_by(|t| t.id.asc())).await?;
            let (first, second) = (tags.get(0).unwrap(), tags.get(1).unwrap());
            tx.amend(first.edit(|t| t.code.set("spare".to_owned())))
                .await?;
            tx.amend(second.edit(|t| t.code.set("a".to_owned())))
                .await?;
            tx.amend(first.edit(|t| t.code.set("b".to_owned()))).await?;
            let refused = tx.find(Tag::all()).await.unwrap_err();
            assert_eq!(refused.code(), "version-exhausted");
            assert_eq!(
                locked(&database, "wg_tag").await,
                [1, 2],
                "the first stage updated both tags before the second refused"
            );
            Ok::<_, AppError>(())
        })
        .await;
    assert_eq!(
        app_failure(result),
        (ErrorKind::Usage, "version-exhausted"),
        "the refusal dooms the attempt"
    );
    assert_eq!(
        common::stored_rows(
            &database,
            "select id, code, version from px.wg_tag order by id"
        )
        .await,
        ["1 a 2147483646", "2 b 2147483646"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn later_stages_continue_only_the_versions_earlier_stages_advanced() {
    let (database, db) = database().await;
    db.transact(async |tx| {
        let first = tx
            .insert(Tag {
                id: 3,
                code: "c".to_owned(),
            })
            .await?;
        let second = tx
            .insert(Tag {
                id: 4,
                code: "d".to_owned(),
            })
            .await?;
        let stored = tx.find(Tag::all().order_by(|t| t.id.asc())).await?;
        tx.amend(first.edit(|t| t.code.set("spare".to_owned())))
            .await?;
        tx.amend(second.edit(|t| t.code.set("c".to_owned())))
            .await?;
        tx.amend(first.edit(|t| t.code.set("d".to_owned()))).await?;
        tx.amend(stored.get(0).unwrap().edit(|t| t.code.set("e".to_owned())))
            .await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(
        common::stored_rows(
            &database,
            "select id, code, version from px.wg_tag order by id"
        )
        .await,
        ["1 e 2147483647", "2 b 2147483646", "3 d 3", "4 c 2"],
        "the inserted tags continue from the versions the first stage advanced, and the stored \
         tag joining the second stage starts from the version it was read at"
    );
}

/// On a single-thread runtime the connection driver cannot answer the first
/// operation's statement before the second operation enters the transaction.
async fn in_order<A, B>(first: impl Future<Output = A>, second: impl Future<Output = B>) -> (A, B) {
    tokio::join!(biased; first, second)
}

#[tokio::test]
async fn a_flush_met_by_a_running_one_follows_every_stage_of_it() {
    let (database, db) = database().await;
    let tag = |id, code: &str| Tag {
        id,
        code: code.to_owned(),
    };
    let read = db
        .transact(async |tx| {
            let first = tx.insert(tag(3, "c")).await?;
            let second = tx.insert(tag(4, "d")).await?;
            tx.find(Tag::all()).await?;
            tx.amend(first.edit(|t| t.code.set("spare".to_owned())))
                .await?;
            tx.amend(second.edit(|t| t.code.set("c".to_owned())))
                .await?;
            tx.amend(first.edit(|t| t.code.set("d".to_owned()))).await?;
            let (owners, tags) = in_order(tx.find(Owner::all()).into_future(), async {
                tx.insert(tag(5, "e")).await?;
                tx.find(Tag::all().order_by(|t| t.id.asc())).await
            })
            .await;
            owners?;
            let codes: Vec<String> = tags?.iter().map(|tag| tag.code.clone()).collect();
            Ok::<_, AppError>(codes)
        })
        .await
        .unwrap();
    assert_eq!(
        read,
        ["a", "b", "d", "c", "e"],
        "the second read follows both stages of the flush the first began"
    );
    assert_eq!(
        common::stored_rows(
            &database,
            "select id, code, version from px.wg_tag order by id"
        )
        .await,
        [
            "1 a 2147483646",
            "2 b 2147483646",
            "3 d 3",
            "4 c 2",
            "5 e 1"
        ],
        "the insertion admitted meanwhile replaces no stage of the flush it met"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_item_one_order_releases_as_current_is_taken_by_another_after_the_release() {
    let (database, db) = database().await;
    db.transact(async |tx| {
        let orders = tx.find(Order::all().order_by(|o| o.id.asc())).await?;
        let (first, second) = (orders.get(0).unwrap(), orders.get(1).unwrap());
        tx.amend(first.edit(|o| o.current_item_id.set(Some(10))))
            .await?;
        tx.find(Order::all()).await?;
        tx.amend(first.edit(|o| o.current_item_id.set(None)))
            .await?;
        tx.amend(second.edit(|o| o.current_item_id.set(Some(10))))
            .await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    let assigned = "update px.wg_order set current_item_id = $1 where id = $2";
    assert_eq!(logged_writes(&database).await, [assigned; 3]);
    assert_eq!(rows(&database, "wg_order").await, ["1 null", "2 10"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_unique_value_handed_from_one_object_to_another_moves_in_the_order_written() {
    let (database, db) = database().await;
    db.transact(async |tx| {
        let badges: Vec<_> = tx
            .find(Badge::all().order_by(|b| b.id.asc()))
            .await?
            .iter()
            .collect();
        tx.amend(badges[0].edit(|b| b.code.set("c".to_owned())))
            .await?;
        tx.amend(badges[1].edit(|b| b.code.set("a".to_owned())))
            .await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    let assigned = "update px.wg_badge set code = $1 where id = $2";
    assert_eq!(logged_writes(&database).await, [assigned, assigned]);
    assert_eq!(rows(&database, "wg_badge").await, ["10 1 c", "11 1 a"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_replacement_chain_authored_referenced_row_first_is_inserted_in_that_order() {
    let (database, db) = database().await;
    db.transact(async |tx| {
        let owner = tx.find(Owner::filter(|o| o.id.eq(1))).one().await?;
        let badges = tx.find(Badge::all().order_by(|b| b.id.asc())).await?;
        for badge in &badges {
            tx.delete(&badge).await?;
        }
        tx.delete(&owner).await?;
        tx.insert(Owner {
            id: 1,
            name: "grace".to_owned(),
        })
        .await?;
        tx.insert(badge(10, 1, "c")).await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(
        logged_writes(&database).await,
        [
            "delete from px.wg_badge where id = any(cast($1 as bigint[]))",
            "delete from px.wg_owner where id = $1",
            "insert into px.wg_owner(id, name) values ($1, $2)",
            "insert into px.wg_badge(id, owner_id, code) values ($1, $2, $3)",
        ]
    );
    assert_eq!(rows(&database, "wg_owner").await, ["1 grace"]);
    assert_eq!(rows(&database, "wg_badge").await, ["10 1 c"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn replacements_of_deleted_rows_share_one_insert_around_an_update_neither_depends_on() {
    let (database, db) = database().await;
    db.transact(async |tx| {
        let owner = tx.find(Owner::filter(|o| o.id.eq(1))).one().await?;
        let badges = tx.find(Badge::all().order_by(|b| b.id.asc())).await?;
        for badge in &badges {
            tx.delete(&badge).await?;
        }
        tx.insert(badge(10, 1, "c")).await?;
        tx.amend(owner.edit(|o| o.name.set("grace".to_owned())))
            .await?;
        tx.insert(badge(11, 1, "d")).await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(
        logged_writes(&database).await,
        [
            "delete from px.wg_badge where id = any(cast($1 as bigint[]))",
            "insert into px.wg_badge(id, owner_id, code) select * from unnest(cast($1 as \
             bigint[]), cast($2 as bigint[]), cast($3 as text[]))",
            "update px.wg_owner set name = $1 where id = $2",
        ]
    );
    assert_eq!(rows(&database, "wg_owner").await, ["1 grace"]);
    assert_eq!(rows(&database, "wg_badge").await, ["10 1 c", "11 1 d"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_deletion_superseding_a_unique_assignment_collapses_with_its_neighbours() {
    let (database, db) = database().await;
    db.transact(async |tx| {
        let badges: Vec<_> = tx
            .find(Badge::all().order_by(|b| b.id.asc()))
            .await?
            .iter()
            .collect();
        tx.amend(badges[0].edit(|b| b.code.set("c".to_owned())))
            .await?;
        tx.delete(&badges[0]).await?;
        tx.delete(&badges[1]).await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(
        logged_writes(&database).await,
        ["delete from px.wg_badge where id = any(cast($1 as bigint[]))"]
    );
    assert_eq!(rows(&database, "wg_badge").await, Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_write_group_holds_at_most_1024_writes() {
    let (database, db) = database().await;
    db.transact(async |tx| {
        for id in 100..1125 {
            tx.insert(Owner {
                id,
                name: format!("owner {id}"),
            })
            .await?;
        }
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_eq!(
        logged_writes(&database).await.len(),
        2,
        "1,025 inserts of one entity take two groups, so two statements"
    );
    assert_eq!(rows(&database, "wg_owner").await.len(), 1026);
}
