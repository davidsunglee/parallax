//! Temporal reads that reach further rows, through relationships, includes
//! and inheritance families: every row reached stands where its root's read
//! stood.

mod common;

use common::{TestDatabase, binding};
use parallax::prelude::*;
use parallax::{
    AsOf, Database, Latest, Node, TemporalCoordinate, TemporalPin, Timestamp, Value, Wire,
    WireQuery,
};
use parallax_fixture_db::{PINNED_POSTGRES, provisioner};
use parallax_postgres::PostgresAdapter;
use serde_json::json;

#[derive(Entity, Debug)]
#[parallax(table = "policy", temporality = bitemporal)]
#[parallax(one_to_many(coverages: Coverage, join(id = policy_id), order_by(id)))]
pub struct Policy {
    #[parallax(primary_key)]
    pub id: i64,
    pub name: String,
}

#[derive(Entity, Debug)]
#[parallax(table = "coverage", temporality = bitemporal)]
#[parallax(reverse_of(policy: Policy.coverages))]
pub struct Coverage {
    #[parallax(primary_key)]
    pub id: i64,
    pub policy_id: i64,
    pub amount: i64,
}

#[derive(Entity, Debug)]
#[parallax(table = "lease", temporality = transaction_time)]
#[parallax(one_to_many(notes: LeaseNote, join(id = lease_id)))]
pub struct Lease {
    #[parallax(primary_key)]
    pub id: i64,
    pub term: String,
}

#[derive(Entity, Debug)]
#[parallax(table = "lease_note")]
#[parallax(reverse_of(lease: Lease.notes))]
pub struct LeaseNote {
    #[parallax(primary_key)]
    pub id: i64,
    pub lease_id: i64,
}

#[derive(Entity, Debug)]
#[parallax(table = "portfolio")]
#[parallax(one_to_many(instruments: Instrument, join(id = portfolio_id), order_by(id)))]
pub struct Portfolio {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity, Debug)]
#[parallax(table = "instrument", temporality = bitemporal)]
#[parallax(strategy = table_per_hierarchy, tag(column = "kind"))]
#[parallax(variants(Bond, Stock))]
pub struct Instrument {
    #[parallax(primary_key)]
    pub id: i64,
    pub portfolio_id: i64,
    pub price: i64,
}

#[derive(Entity, Debug)]
#[parallax(tag_value = "bond")]
pub struct Bond {
    #[parallax(parent)]
    pub instrument: Instrument,
    pub coupon: i64,
}

#[derive(Entity, Debug)]
#[parallax(tag_value = "stock")]
pub struct Stock {
    #[parallax(parent)]
    pub instrument: Instrument,
    pub ticker: String,
}

#[derive(Entity, Debug)]
#[parallax(table = "sheet", temporality = bitemporal)]
#[parallax(one_to_many(rates: Rate, join(id = sheet_id), order_by(id)))]
pub struct Sheet {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity, Debug)]
#[parallax(strategy = table_per_concrete_subtype, temporality = bitemporal)]
#[parallax(variants(DepositRate, LoanRate))]
pub struct Rate {
    #[parallax(primary_key)]
    pub id: i64,
    pub sheet_id: i64,
}

#[derive(Entity, Debug)]
#[parallax(table = "deposit_rate")]
pub struct DepositRate {
    #[parallax(parent)]
    pub rate: Rate,
    pub grade: String,
}

#[derive(Entity, Debug)]
#[parallax(table = "loan_rate")]
pub struct LoanRate {
    #[parallax(parent)]
    pub rate: Rate,
    pub spread: i64,
}

#[derive(Entity, Debug)]
#[parallax(table = "contract", temporality = bitemporal)]
#[parallax(one_to_many(schedules: Schedule, join(id = contract_id)))]
pub struct Contract {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity, Debug)]
#[parallax(table = "schedule", temporality = transaction_time)]
#[parallax(one_to_many(installments: Installment, join(id = schedule_id)))]
pub struct Schedule {
    #[parallax(primary_key)]
    pub id: i64,
    pub contract_id: i64,
    pub stage: String,
}

#[derive(Entity, Debug)]
#[parallax(table = "installment", temporality = bitemporal)]
pub struct Installment {
    #[parallax(primary_key)]
    pub id: i64,
    pub schedule_id: i64,
    pub amount: i64,
}

fn model() -> TypedModel {
    TypedModel::builder()
        .entity::<Policy>()
        .entity::<Coverage>()
        .entity::<Lease>()
        .entity::<LeaseNote>()
        .entity::<Portfolio>()
        .entity::<Instrument>()
        .entity::<Bond>()
        .entity::<Stock>()
        .entity::<Sheet>()
        .entity::<Rate>()
        .entity::<DepositRate>()
        .entity::<LoanRate>()
        .entity::<Contract>()
        .entity::<Schedule>()
        .entity::<Installment>()
        .build()
        .unwrap()
}

fn at(spelled: &str) -> Timestamp {
    spelled.parse().unwrap()
}

const FEBRUARY: &str = "2024-02-01T00:00:00Z";
const JULY: &str = "2024-07-01T00:00:00Z";

/// Policy 1 is Home throughout; policy 2 was Auto until June and Car from
/// then on. Coverage 10 of policy 1 holds 500 until June and 700 from then
/// on; coverage 20 of policy 2 was recorded at 300 and corrected in March
/// to 900. Lease 100 was recorded at 12mo and changed in March to 24mo,
/// and note 1000 is about it. Portfolio 1 holds bond 1 at 100 and stock 2
/// at 200 until June and 250 from then on. Sheet 1 holds loan rate 2 since
/// January, and deposit rate 1 since February. Contract 1's schedule 50
/// was recorded as a draft and finalized in March; its installment 500 holds
/// 10 until June and 20 from then on, and its first 10 was corrected in
/// March to 15.
async fn database() -> TestDatabase {
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    database
        .create_tables(model().domain_model(), binding())
        .await;
    database
        .query(
            "insert into px.policy (id, name, from_z, thru_z, in_z, out_z) values \
             (1, 'Home', '2024-01-01Z', 'infinity', '2024-01-01Z', 'infinity'), \
             (2, 'Auto', '2024-01-01Z', '2024-06-01Z', '2024-01-01Z', 'infinity'), \
             (2, 'Car', '2024-06-01Z', 'infinity', '2024-01-01Z', 'infinity'); \
             insert into px.coverage (id, policy_id, amount, from_z, thru_z, in_z, out_z) values \
             (10, 1, 500, '2024-01-01Z', '2024-06-01Z', '2024-01-01Z', 'infinity'), \
             (10, 1, 700, '2024-06-01Z', 'infinity', '2024-01-01Z', 'infinity'), \
             (20, 2, 300, '2024-01-01Z', 'infinity', '2024-01-01Z', '2024-03-01Z'), \
             (20, 2, 900, '2024-01-01Z', 'infinity', '2024-03-01Z', 'infinity'); \
             insert into px.lease (id, term, in_z, out_z) values \
             (100, '12mo', '2024-01-01Z', '2024-03-01Z'), \
             (100, '24mo', '2024-03-01Z', 'infinity'); \
             insert into px.lease_note (id, lease_id) values (1000, 100); \
             insert into px.portfolio (id) values (1); \
             insert into px.instrument \
             (id, kind, portfolio_id, price, coupon, ticker, from_z, thru_z, in_z, out_z) values \
             (1, 'bond', 1, 100, 5, null, '2024-01-01Z', 'infinity', '2024-01-01Z', 'infinity'), \
             (2, 'stock', 1, 200, null, 'AC', '2024-01-01Z', '2024-06-01Z', '2024-01-01Z', 'infinity'), \
             (2, 'stock', 1, 250, null, 'AC', '2024-06-01Z', 'infinity', '2024-01-01Z', 'infinity'); \
             insert into px.sheet (id, from_z, thru_z, in_z, out_z) values \
             (1, '2024-01-01Z', 'infinity', '2024-01-01Z', 'infinity'); \
             insert into px.deposit_rate (id, sheet_id, grade, from_z, thru_z, in_z, out_z) values \
             (1, 1, 'A', '2024-01-01Z', 'infinity', '2024-02-01Z', 'infinity'); \
             insert into px.loan_rate (id, sheet_id, spread, from_z, thru_z, in_z, out_z) values \
             (2, 1, 125, '2024-01-01Z', 'infinity', '2024-01-01Z', 'infinity'); \
             insert into px.contract (id, from_z, thru_z, in_z, out_z) values \
             (1, '2024-01-01Z', 'infinity', '2024-01-01Z', 'infinity'); \
             insert into px.schedule (id, contract_id, stage, in_z, out_z) values \
             (50, 1, 'draft', '2024-01-01Z', '2024-03-01Z'), \
             (50, 1, 'final', '2024-03-01Z', 'infinity'); \
             insert into px.installment (id, schedule_id, amount, from_z, thru_z, in_z, out_z) values \
             (500, 50, 10, '2024-01-01Z', '2024-06-01Z', '2024-01-01Z', '2024-03-01Z'), \
             (500, 50, 15, '2024-01-01Z', '2024-06-01Z', '2024-03-01Z', 'infinity'), \
             (500, 50, 20, '2024-06-01Z', 'infinity', '2024-01-01Z', 'infinity')",
        )
        .await;
    database
}

async fn connect(database: &TestDatabase) -> Database {
    let adapter = PostgresAdapter::builder(database.endpoint().max_size(2)).build();
    Database::connect(adapter, model(), binding())
        .await
        .unwrap()
}

fn on(spelled: &str) -> TemporalCoordinate {
    TemporalCoordinate::At(at(spelled))
}

/// Where a pin stood, Valid Time first.
fn stood(pin: TemporalPin) -> (Option<TemporalCoordinate>, TemporalCoordinate) {
    (pin.valid_time(), pin.tx_time())
}

#[tokio::test(flavor = "multi_thread")]
async fn an_include_reads_each_related_milestone_where_its_root_stood() {
    let database = database().await;
    let db = connect(&database).await.using_database_login();
    let covered = async |query: parallax::TypedQuery<Policy>| {
        let policies = db
            .find(
                query
                    .order_by(|p| p.id.asc())
                    .include(PolicyFields::coverages),
            )
            .await
            .unwrap();
        policies
            .iter()
            .map(|policy| {
                let coverages = policy.coverages().unwrap();
                coverages.iter().for_each(|coverage| {
                    assert_eq!(coverage.temporal_pin(), policy.temporal_pin());
                });
                let amounts = coverages.iter().map(|coverage| coverage.amount).collect();
                (policy.name.clone(), amounts)
            })
            .collect::<Vec<(String, Vec<i64>)>>()
    };
    let named = |name: &str, amounts: &[i64]| (name.to_owned(), amounts.to_vec());
    assert_eq!(
        covered(Policy::all().valid_time(AsOf(at(FEBRUARY)))).await,
        [named("Home", &[500]), named("Auto", &[900])]
    );
    assert_eq!(
        covered(Policy::all().valid_time(AsOf(at(JULY)))).await,
        [named("Home", &[700]), named("Car", &[900])]
    );
    assert_eq!(
        covered(
            Policy::all()
                .valid_time(AsOf(at(FEBRUARY)))
                .tx_time(AsOf(at(FEBRUARY)))
        )
        .await,
        [named("Home", &[500]), named("Auto", &[300])],
        "a past Transaction Time reaches the coverage as it was recorded then"
    );
    let coverage = db
        .find(
            Coverage::filter(|c| c.id.eq(20))
                .valid_time(AsOf(at(JULY)))
                .include(CoverageFields::policy),
        )
        .one()
        .await
        .unwrap();
    let policy = coverage.policy().unwrap().unwrap();
    assert_eq!(
        (policy.name.as_str(), policy.valid_end()),
        ("Car", parallax::TemporalBound::Infinity)
    );
    assert_eq!(
        stood(policy.temporal_pin()),
        (Some(on(JULY)), TemporalCoordinate::Latest)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_include_past_a_transaction_time_only_hop_reads_where_the_root_stood() {
    let database = database().await;
    let db = connect(&database).await.using_database_login();
    let reached = async |query: parallax::TypedQuery<Contract>| {
        let contract = db
            .find(query.include(|c| c.schedules().installments()))
            .one()
            .await
            .unwrap();
        let schedules = contract.schedules().unwrap();
        let schedule = schedules.iter().next().unwrap();
        assert_eq!(
            stood(schedule.temporal_pin()),
            (None, contract.temporal_pin().tx_time()),
            "the Transaction-Time-only node stands at the root's Transaction Time alone"
        );
        let installments = schedule.installments().unwrap();
        let installment = installments.iter().next().unwrap();
        assert_eq!(installment.temporal_pin(), contract.temporal_pin());
        (schedule.stage.clone(), installment.amount)
    };
    let stage = |stage: &str, amount: i64| (stage.to_owned(), amount);
    assert_eq!(
        reached(Contract::all().valid_time(AsOf(at(FEBRUARY)))).await,
        stage("final", 15)
    );
    assert_eq!(
        reached(Contract::all().valid_time(AsOf(at(JULY)))).await,
        stage("final", 20),
        "the root's Valid Time reaches past the hop that has none"
    );
    assert_eq!(
        reached(
            Contract::all()
                .valid_time(AsOf(at(FEBRUARY)))
                .tx_time(AsOf(at(FEBRUARY)))
        )
        .await,
        stage("draft", 10),
        "a past Transaction Time reaches both levels as they were recorded then"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wire_include_stands_each_temporal_node_where_its_root_stood() {
    let database = database().await;
    let db = connect(&database).await.using_database_login();
    let document = |target: &str, temporal, rel: &str| {
        serde_json::from_value::<WireQuery>(json!({
            "target": target,
            "predicate": { "true": {} },
            "temporal": temporal,
            "includes": [{ "segments": [{ "rel": rel }] }],
        }))
        .unwrap()
    };
    let lease = db
        .find(document(
            "Lease",
            json!({ "transaction-time": { "asOf": "2024-02-01T00:00:00.000000Z" } }),
            "Lease.notes",
        ))
        .one()
        .await
        .unwrap();
    assert_eq!(
        lease.to_wire().get("term"),
        Some(&Value::String("12mo".into()))
    );
    let notes = lease.many("notes").unwrap();
    let note: Node<Wire> = notes.iter().next().unwrap();
    assert_eq!(
        note.temporal_pin(),
        None,
        "a nontemporal node stands nowhere"
    );
    let note = db
        .find(
            serde_json::from_value::<WireQuery>(json!({
                "target": "LeaseNote",
                "predicate": { "true": {} },
                "includes": [{ "segments": [{ "rel": "LeaseNote.lease" }] }],
            }))
            .unwrap(),
        )
        .one()
        .await
        .unwrap();
    let lease = note.one("lease").unwrap().unwrap();
    assert_eq!(
        lease.to_wire().get("term"),
        Some(&Value::String("24mo".into()))
    );
    assert_eq!(
        lease.temporal_pin().map(stood),
        Some((None, TemporalCoordinate::Latest)),
        "a nontemporal root reaches a temporal row at Latest"
    );
    let policy = db
        .find(document(
            "Policy",
            json!({
                "valid-time": { "asOf": "2024-07-01T00:00:00.000000Z" },
                "transaction-time": { "asOf": "2024-02-01T00:00:00.000000Z" },
            }),
            "Policy.coverages",
        ))
        .await
        .unwrap()
        .into_iter()
        .find(|policy| policy.to_wire().get("id") == Some(&Value::Int64(2)))
        .unwrap();
    let coverages = policy.many("coverages").unwrap();
    let coverage = coverages.iter().next().unwrap();
    assert_eq!(coverage.to_wire().get("amount"), Some(&Value::Int64(300)));
    assert_eq!(
        coverage.temporal_pin().map(stood),
        Some((Some(on(JULY)), on(FEBRUARY)))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_relationship_predicate_reads_its_target_where_the_root_stood() {
    let database = database().await;
    let db = connect(&database).await.using_database_login();
    let policies = async |query: parallax::TypedQuery<Policy>| {
        let read = db.find(query.order_by(|p| p.id.asc())).await.unwrap();
        read.iter().map(|policy| policy.id).collect::<Vec<_>>()
    };
    let large = || Policy::filter(|p| p.coverages().any(|c| c.amount.ge(600)));
    assert_eq!(policies(large().valid_time(AsOf(at(FEBRUARY)))).await, [2]);
    assert_eq!(policies(large().valid_time(AsOf(at(JULY)))).await, [1, 2]);
    assert_eq!(
        policies(
            large()
                .valid_time(AsOf(at(FEBRUARY)))
                .tx_time(AsOf(at(FEBRUARY)))
        )
        .await,
        Vec::<i64>::new()
    );
    let of_car = || Coverage::filter(|c| c.policy().name.eq("Car"));
    let coverages = async |query: parallax::TypedQuery<Coverage>| {
        let read = db.find(query).await.unwrap();
        read.iter().map(|coverage| coverage.id).collect::<Vec<_>>()
    };
    assert_eq!(coverages(of_car().valid_time(AsOf(at(JULY)))).await, [20]);
    assert_eq!(
        coverages(of_car().valid_time(AsOf(at(FEBRUARY)))).await,
        Vec::<i64>::new(),
        "the joined policy is the milestone the root's Valid Time selects"
    );
    let noted = async |query: parallax::TypedQuery<LeaseNote>| {
        let read = db.find(query).await.unwrap();
        read.iter().map(|note| note.id).collect::<Vec<_>>()
    };
    assert_eq!(
        noted(LeaseNote::filter(|n| n.lease().term.eq("24mo"))).await,
        [1000]
    );
    assert_eq!(
        noted(LeaseNote::filter(|n| n.lease().term.eq("12mo"))).await,
        Vec::<i64>::new()
    );
    let renewed =
        |term: &'static str| Lease::filter(move |l| l.notes().any(|n| n.lease().term.eq(term)));
    let leases = async |query: parallax::TypedQuery<Lease>| {
        let read = db.find(query).await.unwrap();
        read.iter().map(|lease| lease.id).collect::<Vec<_>>()
    };
    assert_eq!(
        leases(renewed("12mo").tx_time(AsOf(at(FEBRUARY)))).await,
        [100],
        "a root's pin survives a nontemporal hop"
    );
    assert_eq!(
        leases(renewed("12mo").tx_time(Latest)).await,
        Vec::<i64>::new()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_shared_table_family_reads_each_concrete_milestone_at_the_root_s_coordinates() {
    let database = database().await;
    let db = connect(&database).await.using_database_login();
    let instruments = async |instant: &str| {
        let read = db
            .find(
                Instrument::all()
                    .valid_time(AsOf(at(instant)))
                    .order_by(|i| i.id.asc()),
            )
            .await
            .unwrap();
        read.iter()
            .map(|instrument| match instrument.variant() {
                InstrumentVariant::Bond(bond) => (
                    format!("bond {}", bond.coupon),
                    bond.price,
                    bond.valid_start(),
                ),
                InstrumentVariant::Stock(stock) => (
                    format!("stock {}", stock.ticker),
                    stock.price,
                    stock.valid_start(),
                ),
            })
            .collect::<Vec<_>>()
    };
    let january = at("2024-01-01T00:00:00Z");
    let june = at("2024-06-01T00:00:00Z");
    assert_eq!(
        instruments(FEBRUARY).await,
        [
            ("bond 5".to_owned(), 100, january),
            ("stock AC".to_owned(), 200, january)
        ]
    );
    assert_eq!(
        instruments(JULY).await,
        [
            ("bond 5".to_owned(), 100, january),
            ("stock AC".to_owned(), 250, june)
        ]
    );
    let stock = db
        .find(Stock::all().valid_time(AsOf(at(FEBRUARY))))
        .one()
        .await
        .unwrap();
    assert_eq!(
        (stock.price, stood(stock.temporal_pin())),
        (200, (Some(on(FEBRUARY)), TemporalCoordinate::Latest))
    );
    let portfolio = db
        .find(
            Portfolio::all()
                .include(PortfolioFields::instruments)
                .include(|p| p.instruments().narrow::<Stock>()),
        )
        .one()
        .await
        .unwrap();
    let prices: Vec<i64> = portfolio
        .instruments()
        .unwrap()
        .iter()
        .map(|instrument| instrument.price)
        .collect();
    assert_eq!(prices, [100, 250]);
    let stocks = portfolio
        .view(|p| p.instruments().narrow::<Stock>())
        .unwrap();
    let stocks: Vec<_> = stocks
        .iter()
        .map(|stock| (stock.price, stood(stock.temporal_pin())))
        .collect();
    assert_eq!(
        stocks,
        [(
            250,
            (Some(TemporalCoordinate::Latest), TemporalCoordinate::Latest)
        )],
        "a narrowed view fetching a milestone the broad view also holds reads the same one"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn each_table_of_a_concrete_table_family_reads_at_the_root_s_coordinates() {
    let database = database().await;
    let db = connect(&database).await.using_database_login();
    let january = AsOf(at("2024-01-15T00:00:00Z"));
    let rates = async |query: parallax::TypedQuery<Rate>| {
        let read = db.find(query.order_by(|r| r.id.asc())).await.unwrap();
        read.iter()
            .map(|rate| match rate.variant() {
                RateVariant::DepositRate(deposit) => format!("deposit {}", deposit.grade),
                RateVariant::LoanRate(loan) => format!("loan {}", loan.spread),
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        rates(Rate::all().valid_time(Latest).tx_time(january)).await,
        ["loan 125"]
    );
    assert_eq!(
        rates(Rate::all().valid_time(Latest)).await,
        ["deposit A", "loan 125"]
    );
    let deposits = db
        .find(DepositRate::all().valid_time(Latest).tx_time(january))
        .await
        .unwrap();
    assert_eq!(deposits.iter().count(), 0);
    let sheet_rates = async |tx| {
        let sheet = db
            .find(
                Sheet::all()
                    .valid_time(Latest)
                    .tx_time(tx)
                    .include(SheetFields::rates),
            )
            .one()
            .await
            .unwrap();
        let rates = sheet.rates().unwrap();
        rates
            .iter()
            .map(|rate| (rate.id, rate.temporal_pin() == sheet.temporal_pin()))
            .collect::<Vec<_>>()
    };
    assert_eq!(sheet_rates(january).await, [(2, true)]);
}
