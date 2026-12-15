use jiff::Timestamp;
use jiff::civil::{Date, Time};
use parallax::prelude::*;
use parallax::{
    AttributeMetadata, BuildError, DomainModel, EntityIdentity, EntityMetadata, ModelIssues,
    ModelLocation, Multiplicity, NeutralType, PrimaryKeyGeneration, TemporalBound,
    TemporalDimension, Temporality,
};
use parallax_descriptor::{
    DescriptorError, LoadError, PathSegment, check_drift, from_json, from_yaml, to_json, to_yaml,
};
use rust_decimal::Decimal;
use uuid::Uuid;

#[derive(Entity)]
#[parallax(namespace = "sales", table = "orders", optimistic_locking(version: i64))]
pub struct Order {
    #[parallax(
        primary_key,
        key_sequence("order_id", batch_size = 50, initial_value = 1000)
    )]
    pub id: i64,
    pub paid: bool,
    pub quantity: i32,
    pub weight: f32,
    pub ratio: f64,
    pub note: Option<String>,
    pub tags: Vec<String>,
    pub payload: Vec<u8>,
    pub thumbnails: Vec<Vec<u8>>,
    #[parallax(numeric(18, 2))]
    pub total: Decimal,
    #[parallax(numeric(28, 0))]
    pub discounts: Vec<Decimal>,
    pub placed_at: Timestamp,
    pub ship_on: Option<Date>,
    pub cutoff: Time,
    pub tracking: Uuid,
}

#[derive(Entity)]
#[parallax(namespace = "sales", table = "prices", temporality = bitemporal)]
#[parallax(index("prices_sku", attributes(sku), unique))]
pub struct Price {
    #[parallax(primary_key)]
    pub sku_id: Uuid,
    pub sku: String,
    #[parallax(numeric(18, 2))]
    pub amount: Decimal,
}

#[derive(Entity)]
#[parallax(namespace = "sales", table = "credit_limits", temporality = transaction_time)]
pub struct CreditLimit {
    #[parallax(primary_key, key_sequence("credit_limit_id", increment_size = 5))]
    pub id: i32,
    pub amount: i64,
}

const SHARED_YAML: &str = "\
entities:
  - name: CreditLimit
    namespace: sales
    table: credit_limits
    temporality: transaction-time
    attributes:
      - name: id
        type: int32
        primaryKey: true
        pkGeneration: { strategy: key-sequence, name: credit_limit_id, incrementSize: 5 }
      - { name: amount, type: int64 }
  - name: Order
    namespace: sales
    table: orders
    attributes:
      - name: id
        type: int64
        primaryKey: true
        pkGeneration: { strategy: key-sequence, name: order_id, batchSize: 50, initialValue: 1000 }
      - { name: paid, type: boolean }
      - { name: quantity, type: int32 }
      - { name: weight, type: float32 }
      - { name: ratio, type: float64 }
      - { name: note, type: string, nullable: true }
      - { name: tags, type: string, multiplicity: many }
      - { name: payload, type: bytes }
      - { name: thumbnails, type: bytes, multiplicity: many }
      - { name: total, type: 'numeric(18,2)' }
      - { name: discounts, type: 'numeric(28,0)', multiplicity: many }
      - { name: placedAt, type: timestamp }
      - { name: shipOn, type: date, nullable: true }
      - { name: cutoff, type: time }
      - { name: tracking, type: uuid }
      - { name: version, type: int64, optimisticLocking: true }
  - name: Price
    namespace: sales
    table: prices
    temporality: bitemporal
    attributes:
      - { name: skuId, type: uuid, primaryKey: true }
      - { name: sku, type: string }
      - { name: amount, type: 'numeric(18,2)' }
    indices:
      - { name: prices_sku, attributes: [sku], unique: true }
";

/// One entity with every key-generation, version, multiplicity and
/// temporality default spelled out.
const SPELLED_DEFAULTS_YAML: &str = "\
entities:
  - name: Ledger
    table: ledger
    temporality: nontemporal
    attributes:
      - name: id
        type: int64
        primaryKey: true
        multiplicity: one
        optimisticLocking: false
        pkGeneration: { strategy: key-sequence, name: ledger_id, batchSize: 100, initialValue: 1, incrementSize: 1 }
  - name: Tag
    table: tags
    attributes:
      - { name: code, type: string, primaryKey: true, pkGeneration: application-assigned }
";

const CANONICAL_DEFAULTS_YAML: &str = "\
entities:
  - name: Ledger
    table: ledger
    attributes:
      - name: id
        type: int64
        primaryKey: true
        pkGeneration:
          strategy: key-sequence
          name: ledger_id
  - name: Tag
    table: tags
    attributes:
      - name: code
        type: string
        primaryKey: true
";

fn compiled() -> DomainModel {
    TypedModel::builder()
        .entity::<Order>()
        .entity::<Price>()
        .entity::<CreditLimit>()
        .build()
        .unwrap()
        .domain_model()
        .clone()
}

fn entity<'m>(model: &'m DomainModel, name: &'static str) -> EntityMetadata<'m> {
    model
        .entity(&EntityIdentity::new(Some("sales"), name))
        .unwrap()
}

fn index<'m>(entity: EntityMetadata<'m>, name: &str) -> Vec<&'m str> {
    names(entity.index(name).unwrap().attributes())
}

fn names<'m>(attributes: impl Iterator<Item = AttributeMetadata<'m>>) -> Vec<&'m str> {
    attributes.map(|attribute| attribute.name()).collect()
}

#[test]
fn every_scalar_key_version_and_temporality_matches_its_descriptor() {
    let compiled = compiled();
    let shared = from_yaml(SHARED_YAML).unwrap();
    check_drift(&compiled, &shared).unwrap();
    let yaml = to_yaml(&compiled).unwrap();
    assert_eq!(yaml, to_yaml(&shared).unwrap());
    check_drift(&compiled, &from_yaml(&yaml).unwrap()).unwrap();
    check_drift(&compiled, &from_json(&to_json(&compiled).unwrap()).unwrap()).unwrap();
}

#[test]
fn export_omits_every_spelled_default() {
    let spelled = from_yaml(SPELLED_DEFAULTS_YAML).unwrap();
    assert_eq!(to_yaml(&spelled).unwrap(), CANONICAL_DEFAULTS_YAML);
    let ledger = spelled
        .entity(&EntityIdentity::new(None, "Ledger"))
        .unwrap();
    assert_eq!(ledger.temporality(), Temporality::Nontemporal);
    assert_eq!(ledger.as_of_axes().count(), 0);
    let sequence = ledger.primary_key().key_sequence().unwrap();
    assert_eq!(
        (
            sequence.name(),
            sequence.batch_size(),
            sequence.initial_value(),
            sequence.increment_size()
        ),
        ("ledger_id", 100, 1, 1)
    );
    let tag = spelled.entity(&EntityIdentity::new(None, "Tag")).unwrap();
    assert_eq!(
        tag.primary_key().key_generation(),
        Some(&PrimaryKeyGeneration::ApplicationAssigned)
    );
    assert!(tag.primary_key().key_sequence().is_none());
}

#[test]
fn field_types_declare_nullability_multiplicity_and_neutral_type() {
    let model = compiled();
    let order = entity(&model, "Order");
    let facts = |name| {
        let attribute = order.attribute(name).unwrap();
        (
            attribute.neutral_type(),
            attribute.nullable(),
            attribute.multiplicity(),
        )
    };
    assert_eq!(
        facts("note"),
        (NeutralType::String, true, Multiplicity::One)
    );
    assert_eq!(
        facts("tags"),
        (NeutralType::String, false, Multiplicity::Many)
    );
    assert_eq!(
        facts("payload"),
        (NeutralType::Bytes, false, Multiplicity::One)
    );
    assert_eq!(
        facts("thumbnails"),
        (NeutralType::Bytes, false, Multiplicity::Many)
    );
    assert_eq!(
        facts("discounts"),
        (
            NeutralType::numeric(28, 0).unwrap(),
            false,
            Multiplicity::Many
        )
    );
    assert_eq!(
        facts("shipOn"),
        (NeutralType::Date, true, Multiplicity::One)
    );
}

#[test]
fn the_version_and_key_sequence_read_back_from_the_model() {
    let model = compiled();
    let order = entity(&model, "Order");
    let version = order.version().unwrap();
    assert_eq!(
        (version.name(), version.neutral_type(), version.column()),
        ("version", NeutralType::Int64, "version")
    );
    assert!(version.optimistic_locking() && version.framework_owned());
    assert_eq!(names(order.attributes()).last(), Some(&"version"));
    let sequence = order.primary_key().key_sequence().unwrap();
    assert_eq!(
        (
            sequence.name(),
            sequence.batch_size(),
            sequence.initial_value(),
            sequence.increment_size()
        ),
        ("order_id", 50, 1000, 1)
    );
    assert!(!order.primary_key().framework_owned());
    assert!(entity(&model, "Price").version().is_none());
}

#[test]
fn a_temporality_derives_its_axes_endpoints_and_key_index() {
    let model = compiled();
    let price = entity(&model, "Price");
    assert_eq!(price.temporality(), Temporality::Bitemporal);
    let axes: Vec<_> = price
        .as_of_axes()
        .map(|axis| {
            (
                axis.dimension(),
                (axis.start().name(), axis.start().column()),
                (axis.end().name(), axis.end().column()),
            )
        })
        .collect();
    assert_eq!(
        axes,
        [
            (
                TemporalDimension::ValidTime,
                ("validStart", "from_z"),
                ("validEnd", "thru_z")
            ),
            (
                TemporalDimension::TransactionTime,
                ("txStart", "in_z"),
                ("txEnd", "out_z")
            ),
        ]
    );
    assert_eq!(
        names(price.attributes()),
        [
            "skuId",
            "sku",
            "amount",
            "validStart",
            "validEnd",
            "txStart",
            "txEnd"
        ]
    );
    assert_eq!(
        names(price.authored_attributes()),
        ["skuId", "sku", "amount"]
    );
    let owned: Vec<&str> = price
        .attributes()
        .filter(AttributeMetadata::framework_owned)
        .map(|attribute| attribute.name())
        .collect();
    assert_eq!(owned, ["validStart", "validEnd", "txStart", "txEnd"]);
    let start = price.attribute("txStart").unwrap();
    assert_eq!(start.neutral_type(), NeutralType::Timestamp);
    assert!(!start.nullable() && !start.read_only());
    assert_eq!(index(price, "prices_pk"), ["skuId", "txEnd", "validEnd"]);
    assert_eq!(index(price, "prices_sku"), ["sku"]);

    let credit_limit = entity(&model, "CreditLimit");
    assert!(
        credit_limit
            .as_of_axis(TemporalDimension::ValidTime)
            .is_none()
    );
    let transaction_time = credit_limit
        .as_of_axis(TemporalDimension::TransactionTime)
        .unwrap();
    assert_eq!(transaction_time.end().name(), "txEnd");
    assert_eq!(index(credit_limit, "credit_limits_pk"), ["id", "txEnd"]);
}

fn formation_issues(model: Result<TypedModel, BuildError>) -> ModelIssues {
    match model {
        Err(BuildError::Model(issues)) => issues,
        other => panic!("formation did not refuse the model: {other:?}"),
    }
}

fn issues(issues: &ModelIssues) -> Vec<(String, &'static str, Vec<String>)> {
    issues
        .iter()
        .map(|issue| {
            (
                issue.location().to_string(),
                issue.code(),
                issue.related().iter().map(ToString::to_string).collect(),
            )
        })
        .collect()
}

fn load_issues(descriptor: &str) -> Vec<(String, &'static str, Vec<String>)> {
    match from_yaml(descriptor) {
        Err(LoadError::Model(refused)) => issues(&refused),
        other => panic!("a formation refusal, not {other:?}"),
    }
}

#[derive(Entity)]
#[parallax(table = "invoices")]
pub struct Invoice {
    #[parallax(primary_key, key_sequence("order_id", batch_size = 20))]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "balances", temporality = transaction_time, optimistic_locking(version: i32))]
pub struct Balance {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "rates", temporality = bitemporal)]
pub struct Rate {
    #[parallax(primary_key)]
    pub id: i64,
    pub valid_start: Timestamp,
}

#[test]
fn derived_declarations_reach_every_rule_set() {
    let refused = formation_issues(
        TypedModel::builder()
            .entity::<Order>()
            .entity::<Invoice>()
            .entity::<Balance>()
            .build(),
    );
    let related = |location: &str| vec![location.to_owned()];
    assert_eq!(
        issues(&refused),
        [
            (
                "Balance.version".to_owned(),
                "concurrency-temporal-explicit-version",
                related("Balance transaction-time axis")
            ),
            (
                "sales.Order.id".to_owned(),
                "pk-gen-key-sequence-conflict",
                related("Invoice.id")
            ),
        ]
    );
}

#[test]
fn an_authored_endpoint_name_is_refused_before_the_rule_sets_run() {
    let refused = formation_issues(
        TypedModel::builder()
            .entity::<Invoice>()
            .entity::<Order>()
            .entity::<Rate>()
            .build(),
    );
    let related = |location: &str| vec![location.to_owned()];
    assert_eq!(
        issues(&refused),
        [
            (
                "Rate.validStart".to_owned(),
                "metamodel-local-member-collision",
                related("Rate.validStart")
            ),
            (
                "Rate.validStart".to_owned(),
                "metamodel-temporal-member-reserved",
                related("Rate valid-time axis")
            ),
        ]
    );
}

#[test]
fn every_disagreeing_allocator_is_reported_from_a_descriptor() {
    let found = load_issues(
        "\
entities:
  - name: A
    table: a
    attributes:
      - { name: id, type: int64, primaryKey: true, pkGeneration: { strategy: key-sequence, name: shared } }
  - name: B
    table: b
    attributes:
      - { name: id, type: int32, primaryKey: true, pkGeneration: { strategy: key-sequence, name: shared } }
  - name: C
    table: c
    attributes:
      - { name: id, type: int64, primaryKey: true, pkGeneration: { strategy: key-sequence, name: shared, initialValue: 7 } }
  - name: D
    table: d
    attributes:
      - { name: id, type: int64, primaryKey: true, pkGeneration: { strategy: key-sequence, name: shared } }
",
    );
    let related = |location: &str| vec![location.to_owned()];
    assert_eq!(
        found,
        [
            (
                "B.id".to_owned(),
                "pk-gen-key-sequence-conflict",
                related("A.id")
            ),
            (
                "C.id".to_owned(),
                "pk-gen-key-sequence-conflict",
                related("A.id")
            ),
        ]
    );
}

#[test]
fn an_authored_index_naming_an_endpoint_is_refused() {
    let found = load_issues(
        "\
entity:
  name: Rate
  table: rates
  temporality: transaction-time
  attributes:
    - { name: id, type: int64, primaryKey: true }
    - { name: validStart, type: timestamp }
  indices:
    - { name: rates_current, attributes: [id, txEnd] }
",
    );
    assert_eq!(
        found,
        [
            (
                "Rate.validStart".to_owned(),
                "metamodel-temporal-member-reserved",
                vec![]
            ),
            (
                "Rate.rates_current".to_owned(),
                "metamodel-index-temporal-attribute",
                vec!["Rate.txEnd".to_owned()]
            ),
        ]
    );
}

#[test]
fn a_derived_endpoint_declared_by_hand_is_a_value_violation_beside_bad_spellings() {
    let refused = from_yaml(
        "\
entity:
  name: Rate
  table: rates
  temporality: bitemporal
  attributes:
    - { name: id, type: int64, primaryKey: true }
    - { name: validEnd, type: timestamp }
    - { name: amount, type: 'numeric(2,5)' }
",
    )
    .unwrap_err();
    let LoadError::Descriptor(DescriptorError::Value(found)) = &refused else {
        panic!("a value-phase refusal, not {refused:?}");
    };
    let found: Vec<(String, &str)> = found
        .iter()
        .map(|violation| {
            let path: Vec<String> = violation
                .path()
                .iter()
                .map(|segment| match segment {
                    PathSegment::Name(name) => name.clone(),
                    PathSegment::Index(index) => index.to_string(),
                })
                .collect();
            (path.join("/"), violation.rule())
        })
        .collect();
    assert_eq!(
        found,
        [
            (
                "entity/attributes/1/name".to_owned(),
                "temporal-attribute-declared"
            ),
            (
                "entity/attributes/2/type".to_owned(),
                "type-spelling-invalid"
            ),
        ]
    );
}

#[test]
fn an_as_of_axis_location_sorts_between_attributes_and_indices() {
    let entity = || EntityIdentity::new(None, "Rate");
    let locations = [
        ModelLocation::Attribute(entity(), "z".into()),
        ModelLocation::AsOfAxis(entity(), TemporalDimension::ValidTime),
        ModelLocation::AsOfAxis(entity(), TemporalDimension::TransactionTime),
        ModelLocation::Index(entity(), "a".into()),
    ];
    assert!(locations.windows(2).all(|pair| pair[0] < pair[1]));
}

#[test]
fn an_open_end_follows_every_instant_and_names_none() {
    let june: parallax::Timestamp = "2024-06-01T00:00:00Z".parse().unwrap();
    let last = parallax::Timestamp::MAX;
    assert!(TemporalBound::At(last) < TemporalBound::Infinity);
    assert_eq!(TemporalBound::At(june).instant(), Some(june));
    assert_eq!(TemporalBound::Infinity.instant(), None);
    assert!(TemporalBound::Infinity.is_infinity());
    assert!(!TemporalBound::At(june).is_infinity());
    assert_eq!(TemporalBound::Infinity.to_string(), "infinity");
    assert_eq!(TemporalBound::At(june).to_string(), june.to_string());
}
