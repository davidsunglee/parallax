//! A flush's Write Groups: referenced rows inserted before the rows that
//! reference them and deleted after them, and a unique value handed from
//! one object to another in the order its writes were made.

mod common;

use common::{AppError, adapter, binding, log_writes, logged_writes};
use parallax::prelude::*;
use parallax::{Database, ScopedDatabase};
use parallax_fixture_db::{PINNED_POSTGRES, TestDatabase, provisioner};

/// An entity whose rows reference an owner's and carry a unique code. It
/// sorts before its owner, so only its referential rank orders it after.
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

/// An entity whose rows carry a unique name.
#[derive(Entity, Debug, Clone)]
#[parallax(table = "wg_owner")]
#[parallax(one_to_many(badges: Badge, join(id = owner_id)))]
#[parallax(index("wg_owner_name", attributes(name), unique))]
pub struct Owner {
    #[parallax(primary_key)]
    pub id: i64,
    pub name: String,
}

fn model() -> TypedModel {
    TypedModel::builder()
        .entity::<Badge>()
        .entity::<Owner>()
        .build()
        .unwrap()
}

/// A database whose badges reference their owner through a foreign key,
/// holding owner 1 with badges `a` and `b`, and logging writes to both
/// tables.
async fn database() -> (TestDatabase, ScopedDatabase) {
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    database
        .create_tables(model().domain_model(), binding())
        .await;
    database
        .query(
            "alter table px.wg_badge add foreign key (owner_id) references px.wg_owner (id); \
             insert into px.wg_owner (id, name) values (1, 'ada'); \
             insert into px.wg_badge (id, owner_id, code) values (10, 1, 'a'), (11, 1, 'b')",
        )
        .await;
    log_writes(&database, "px.wg_owner").await;
    log_writes(&database, "px.wg_badge").await;
    let db = Database::connect(adapter(&database), model(), binding())
        .await
        .unwrap()
        .using_database_login();
    (database, db)
}

/// Each stored row of `table` as its cells joined by spaces, in key order.
async fn rows(database: &TestDatabase, table: &str) -> Vec<String> {
    database
        .query(&format!("select * from px.{table} order by id"))
        .await
        .into_iter()
        .map(|row| row.into_iter().flatten().collect::<Vec<_>>().join(" "))
        .collect()
}

fn badge(id: i64, owner_id: i64, code: &str) -> Badge {
    Badge {
        id,
        owner_id,
        code: code.to_owned(),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_referenced_row_is_inserted_before_and_deleted_after_the_rows_referencing_it() {
    let (database, db) = database().await;
    db.transact(async |tx| {
        tx.insert(badge(20, 2, "c")).await?;
        tx.insert(Owner {
            id: 2,
            name: "grace".to_owned(),
        })
        .await?;
        tx.insert(badge(21, 2, "d")).await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    db.transact(async |tx| {
        let owner = tx.find(Owner::filter(|o| o.id.eq(2))).one().await?;
        let badges = tx.find(Badge::filter(|b| b.owner_id.eq(2))).await?;
        tx.delete(&owner).await?;
        for badge in &badges {
            tx.delete(&badge).await?;
        }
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
async fn replacements_of_deleted_rows_are_inserted_referenced_row_first() {
    let (database, db) = database().await;
    db.transact(async |tx| {
        let owner = tx.find(Owner::filter(|o| o.id.eq(1))).one().await?;
        let badges = tx.find(Badge::all().order_by(|b| b.id.asc())).await?;
        for badge in &badges {
            tx.delete(&badge).await?;
        }
        tx.delete(&owner).await?;
        tx.insert(badge(10, 1, "c")).await?;
        tx.insert(Owner {
            id: 1,
            name: "grace".to_owned(),
        })
        .await?;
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
async fn a_later_replacement_of_a_deleted_row_follows_every_write_authored_before_it() {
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
    let inserted = "insert into px.wg_badge(id, owner_id, code) values ($1, $2, $3)";
    assert_eq!(
        logged_writes(&database).await,
        [
            "delete from px.wg_badge where id = any(cast($1 as bigint[]))",
            inserted,
            "update px.wg_owner set name = $1 where id = $2",
            inserted,
        ]
    );
    assert_eq!(rows(&database, "wg_owner").await, ["1 grace"]);
    assert_eq!(rows(&database, "wg_badge").await, ["10 1 c", "11 1 d"]);
}

/// Beside owners 2 `lin` and 3 `kim`, owner 1 and its badges deleted,
/// badge 10 inserted again under `badge_owner`, then `between` written over
/// owner 2 before owner 1 is inserted again as `name`.
async fn replace_around(
    between: Verb,
    badge_owner: i64,
    name: &str,
) -> (TestDatabase, Vec<String>) {
    let (database, db) = database().await;
    database
        .query(
            "insert into px.wg_owner (id, name) values (2, 'lin'), (3, 'kim'); \
             delete from px.write_log",
        )
        .await;
    db.transact(async |tx| {
        let owner = tx.find(Owner::filter(|o| o.id.eq(1))).one().await?;
        let other = tx.find(Owner::filter(|o| o.id.eq(2))).one().await?;
        let badges = tx.find(Badge::all().order_by(|b| b.id.asc())).await?;
        for badge in &badges {
            tx.delete(&badge).await?;
        }
        tx.delete(&owner).await?;
        tx.insert(badge(10, badge_owner, "c")).await?;
        match between {
            Verb::Amend => {
                tx.amend(other.edit(|o| o.name.set("grace".to_owned())))
                    .await?;
            }
            Verb::Delete => tx.delete(&other).await?,
        }
        tx.insert(Owner {
            id: 1,
            name: name.to_owned(),
        })
        .await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    let logged = logged_writes(&database).await;
    assert_eq!(
        rows(&database, "wg_badge").await,
        [format!("10 {badge_owner} c")]
    );
    (database, logged)
}

#[derive(Clone, Copy)]
enum Verb {
    Amend,
    Delete,
}

#[tokio::test(flavor = "multi_thread")]
async fn a_replacement_of_a_referenced_row_precedes_its_referencing_replacement_across_an_update() {
    let (database, logged) = replace_around(Verb::Amend, 1, "ada").await;
    assert_eq!(
        logged,
        [
            "delete from px.wg_badge where id = any(cast($1 as bigint[]))",
            "delete from px.wg_owner where id = $1",
            "insert into px.wg_owner(id, name) values ($1, $2)",
            "insert into px.wg_badge(id, owner_id, code) values ($1, $2, $3)",
            "update px.wg_owner set name = $1 where id = $2",
        ]
    );
    assert_eq!(
        rows(&database, "wg_owner").await,
        ["1 ada", "2 grace", "3 kim"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_replacement_of_a_referenced_row_precedes_its_referencing_replacement_across_a_deletion()
{
    let (database, logged) = replace_around(Verb::Delete, 1, "ada").await;
    let deleted = "delete from px.wg_owner where id = $1";
    assert_eq!(
        logged,
        [
            "delete from px.wg_badge where id = any(cast($1 as bigint[]))",
            deleted,
            "insert into px.wg_owner(id, name) values ($1, $2)",
            "insert into px.wg_badge(id, owner_id, code) values ($1, $2, $3)",
            deleted,
        ]
    );
    assert_eq!(rows(&database, "wg_owner").await, ["1 ada", "3 kim"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_replacement_follows_an_update_releasing_its_unique_value_past_an_unrelated_replacement()
{
    let (database, logged) = replace_around(Verb::Amend, 2, "lin").await;
    assert_eq!(
        logged,
        [
            "delete from px.wg_badge where id = any(cast($1 as bigint[]))",
            "delete from px.wg_owner where id = $1",
            "insert into px.wg_badge(id, owner_id, code) values ($1, $2, $3)",
            "update px.wg_owner set name = $1 where id = $2",
            "insert into px.wg_owner(id, name) values ($1, $2)",
        ]
    );
    assert_eq!(
        rows(&database, "wg_owner").await,
        ["1 lin", "2 grace", "3 kim"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_replacement_follows_a_deletion_releasing_its_unique_value_past_an_unrelated_replacement()
{
    let (database, logged) = replace_around(Verb::Delete, 3, "lin").await;
    let deleted = "delete from px.wg_owner where id = $1";
    assert_eq!(
        logged,
        [
            "delete from px.wg_badge where id = any(cast($1 as bigint[]))",
            deleted,
            "insert into px.wg_badge(id, owner_id, code) values ($1, $2, $3)",
            deleted,
            "insert into px.wg_owner(id, name) values ($1, $2)",
        ]
    );
    assert_eq!(rows(&database, "wg_owner").await, ["1 lin", "3 kim"]);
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
