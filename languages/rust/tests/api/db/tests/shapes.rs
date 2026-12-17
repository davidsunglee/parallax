use parallax::prelude::*;
use parallax::{BindingPhase, Database, Value, Wire};
use parallax_fixture_db::{PINNED_POSTGRES, provisioner};
use parallax_postgres::{PostgresAdapter, PostgresBinding, PostgresTable};

#[derive(Entity)]
#[parallax(namespace = "billing", table = "payments", temporality = transaction_time)]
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
#[parallax(
    namespace = "billing",
    strategy = table_per_concrete_subtype,
    temporality = transaction_time
)]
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

fn model() -> TypedModel {
    TypedModel::builder()
        .entity::<Payment>()
        .entity::<CardPayment>()
        .entity::<VoucherPayment>()
        .entity::<Vehicle>()
        .entity::<Van>()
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
async fn a_temporal_family_reads_and_amends_the_collections_its_concretes_hold() {
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    let binding = || PostgresBinding::default().namespace("billing", "px");
    database
        .create_tables(model().domain_model(), binding())
        .await;
    let db = Database::connect(
        PostgresAdapter::builder(database.endpoint()).build(),
        model(),
        binding(),
    )
    .await
    .unwrap()
    .using_database_login();
    db.transact(async |tx| {
        tx.insert(VoucherPayment {
            payment: Payment { id: 1, amount: 5 },
            codes: vec!["late".to_owned()],
        })
        .await?;
        tx.insert(CardPayment {
            payment: Payment { id: 2, amount: 7 },
            last_four: "4242".to_owned(),
        })
        .await?;
        tx.insert(Van {
            vehicle: Vehicle { id: 1 },
            plates: vec!["EL 12345".to_owned()],
        })
        .await
        .map(drop)
    })
    .await
    .unwrap();
    db.transact(async |tx| {
        let voucher = tx
            .find(VoucherPayment::filter(|v| v.payment.id.eq(1)))
            .one()
            .await?;
        tx.amend(voucher.edit(|v| v.codes.set(vec!["late".to_owned(), "gift".to_owned()])))
            .await?;
        let van = tx.find(Van::all()).one().await?;
        tx.amend(van.edit(|v| v.plates.set(Vec::new()))).await?;
        Ok::<_, parallax::Error>(())
    })
    .await
    .unwrap();
    let payments = db.find(Wire::query("billing.Payment")).await.unwrap();
    let mut codes: Vec<_> = payments
        .iter()
        .map(|payment| {
            let wire = payment.to_wire();
            let id = match wire.get("id") {
                Some(Value::Int64(id)) => *id,
                other => panic!("a payment's key is an i64, not {other:?}"),
            };
            (id, wire.field("codes").is_some())
        })
        .collect();
    codes.sort_unstable();
    assert_eq!(
        codes.iter().map(|(_, holds)| *holds).collect::<Vec<_>>(),
        [true, false],
        "only the voucher holds codes"
    );
    let voucher = db
        .find(VoucherPayment::filter(|v| v.payment.id.eq(1)))
        .one()
        .await
        .unwrap();
    assert_eq!(voucher.codes, ["late", "gift"]);
    assert_eq!(
        db.find(Van::all()).one().await.unwrap().plates,
        Vec::<String>::new()
    );
    let history = database
        .query("select count(*) from px.payments where id = 1")
        .await;
    assert_eq!(history[0][0].as_deref(), Some("2"));
}
