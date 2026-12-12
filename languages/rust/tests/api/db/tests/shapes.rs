mod common;

use common::failure;
use parallax::prelude::*;
use parallax::{BindingPhase, Database, ErrorKind, Version, Wire};
use parallax_fixture_db::{PINNED_POSTGRES, provisioner};
use parallax_postgres::{PostgresAdapter, PostgresBinding, PostgresTable};

#[derive(Entity)]
#[parallax(namespace = "billing", table = "payments")]
#[parallax(strategy = table_per_hierarchy, tag(column = "kind"))]
#[parallax(variants(CardPayment, VoucherPayment))]
pub struct Payment {
    #[parallax(primary_key)]
    pub id: i64,
    pub amount: i64,
}

#[derive(Entity)]
#[parallax(namespace = "billing", tag_value = "card")]
pub struct CardPayment {
    #[parallax(parent)]
    pub payment: Payment,
    pub last_four: String,
}

#[derive(Entity)]
#[parallax(namespace = "billing", tag_value = "voucher")]
pub struct VoucherPayment {
    #[parallax(parent)]
    pub payment: Payment,
    pub codes: Vec<String>,
}

#[derive(Entity)]
#[parallax(namespace = "billing", strategy = table_per_concrete_subtype)]
#[parallax(variants(Van))]
pub struct Vehicle {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(namespace = "billing", table = "vans")]
pub struct Van {
    #[parallax(parent)]
    pub vehicle: Vehicle,
    pub plates: Vec<String>,
}

#[derive(Entity)]
#[parallax(namespace = "billing", table = "fees")]
pub struct Fee {
    #[parallax(primary_key)]
    pub id: i64,
    pub codes: Vec<String>,
}

#[derive(Entity)]
#[parallax(namespace = "billing", table = "levies", optimistic_locking(version: i32))]
pub struct Levy {
    #[parallax(primary_key)]
    pub id: i64,
    pub codes: Vec<String>,
}

fn model() -> TypedModel {
    TypedModel::builder()
        .entity::<Payment>()
        .entity::<CardPayment>()
        .entity::<VoucherPayment>()
        .entity::<Vehicle>()
        .entity::<Van>()
        .entity::<Fee>()
        .entity::<Levy>()
        .build()
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subtype_of_a_shared_table_owns_no_table_to_bind() {
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    let adapter = PostgresAdapter::builder(database.missing_database_endpoint()).build();
    let binding = PostgresBinding::default()
        .namespace("billing", "px")
        .entity(
            CardPayment::IDENTITY,
            PostgresTable::default().name("cards"),
        );
    let error = Database::connect(adapter, model(), binding)
        .await
        .unwrap_err();
    let refusal = error.as_binding_refusal().unwrap();
    assert_eq!(refusal.phase(), BindingPhase::Resolution);
    assert_eq!(
        refusal
            .issues()
            .iter()
            .map(parallax::BindingIssue::code)
            .collect::<Vec<_>>(),
        ["binding-entity-owns-no-table"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_refuses_an_entity_that_is_not_plain() {
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    let db = Database::connect(
        PostgresAdapter::builder(database.endpoint()).build(),
        model(),
        PostgresBinding::default().namespace("billing", "px"),
    )
    .await
    .unwrap()
    .using_database_login();
    let unsupported = (ErrorKind::Usage, "entity-shape-unsupported");
    assert_eq!(failure(db.find(Vehicle::all()).await), unsupported);
    assert_eq!(failure(db.find(Payment::all()).await), unsupported);
    assert_eq!(failure(db.find(Van::all()).await), unsupported);
    assert_eq!(
        failure(db.find(Wire::query("billing.Fee")).await),
        unsupported
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_write_refuses_an_entity_that_is_not_plain_before_reading_its_payload() {
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    let db = Database::connect(
        PostgresAdapter::builder(database.endpoint()).build(),
        model(),
        PostgresBinding::default().namespace("billing", "px"),
    )
    .await
    .unwrap()
    .using_database_login();
    db.transact(async |tx| {
        let unsupported = (ErrorKind::Usage, "entity-shape-unsupported");
        assert_eq!(
            failure(
                tx.insert(Van {
                    vehicle: Vehicle { id: 1 },
                    plates: Vec::new(),
                })
                .await
            ),
            unsupported
        );
        assert_eq!(
            failure(tx.insert(Wire::row("billing.Van").set("id", 1_i64)).await),
            unsupported
        );
        assert_eq!(
            failure(tx.insert(Wire::row("billing.Fee").set("id", 1_i64)).await),
            unsupported
        );
        assert_eq!(
            failure(
                tx.insert(Fee {
                    id: 1,
                    codes: vec!["late".to_owned()],
                })
                .await
            ),
            unsupported
        );
        let levy = || Levy::if_version(1, "1".parse::<Version>().unwrap());
        let codes = || vec!["late".to_owned()];
        assert_eq!(
            failure(tx.amend(levy().edit(|l| l.codes.set(codes()))).await),
            unsupported
        );
        assert_eq!(
            failure(tx.replace(levy().edit(|l| l.codes.set(codes()))).await),
            unsupported
        );
        assert_eq!(
            failure(
                tx.replace(levy().with(Levy {
                    id: 1,
                    codes: codes(),
                }))
                .await
            ),
            unsupported
        );
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
}
