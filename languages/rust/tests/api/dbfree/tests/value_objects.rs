// The field tokens of an entity 32 value objects deep are `Sync` through
// each level, which takes the compiler past its default recursion limit.
#![recursion_limit = "256"]

use parallax::prelude::*;
use parallax::{
    BuildError, DomainModel, EntityIdentity, ModelIssues, Multiplicity, NeutralType, Value, Wire,
    WireValueObjectInput,
};
use parallax_descriptor::{
    DriftError, LoadError, check_drift, from_json, from_yaml, to_json, to_yaml,
};
#[expect(
    dead_code,
    reason = "the tests form models from these declarations and build no object"
)]
mod customer {
    use parallax::prelude::*;

    #[derive(ValueObject)]
    pub struct Address {
        pub street: String,
        pub city: Option<String>,
        pub geo: Option<Geo>,
        pub phones: Vec<Phone>,
    }

    #[derive(ValueObject)]
    pub struct Geo {
        pub country: Option<String>,
        pub elevation: Option<f64>,
        pub point: Option<Point>,
    }

    #[derive(ValueObject)]
    pub struct Point {
        pub lat: Option<f64>,
        pub lon: Option<f64>,
    }

    #[derive(ValueObject)]
    pub struct Phone {
        pub r#type: Option<String>,
        pub number: Option<String>,
    }

    #[derive(ValueObject)]
    pub struct DepotAddress {
        pub line: Option<String>,
        pub postcode: Option<String>,
    }

    #[derive(Entity)]
    #[parallax(namespace = "parallax.compatibility", table = "customer")]
    #[parallax(one_to_many(locations: Location, join(id = customer_id), dependent, order_by(id)))]
    #[parallax(one_to_many(depots: Depot, join(id = customer_id), dependent, order_by(id)))]
    pub struct Customer {
        #[parallax(primary_key)]
        pub id: i64,
        #[parallax(max_length = 64)]
        pub name: String,
        pub address: Option<Address>,
    }

    #[derive(Entity)]
    #[parallax(namespace = "parallax.compatibility", table = "location")]
    #[parallax(reverse_of(customer: Customer.locations))]
    #[parallax(index("location_customer_id", attributes(customer_id)))]
    pub struct Location {
        #[parallax(primary_key)]
        pub id: i64,
        pub customer_id: i64,
        #[parallax(max_length = 64)]
        pub label: String,
        pub address: Option<Address>,
    }

    #[derive(Entity)]
    #[parallax(namespace = "parallax.compatibility", table = "depot")]
    #[parallax(reverse_of(customer: Customer.depots))]
    #[parallax(index("depot_customer_id", attributes(customer_id)))]
    pub struct Depot {
        #[parallax(primary_key)]
        pub id: i64,
        pub customer_id: i64,
        #[parallax(max_length = 64)]
        pub label: String,
        pub address: Option<DepotAddress>,
    }
}

/// A shared model of the corpus.
fn corpus_model(name: &str) -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../../core/compatibility/models")
        .join(name);
    std::fs::read_to_string(path).unwrap()
}

fn customers() -> DomainModel {
    TypedModel::builder()
        .entity::<customer::Customer>()
        .entity::<customer::Location>()
        .entity::<customer::Depot>()
        .build()
        .unwrap()
        .domain_model()
        .clone()
}

#[test]
fn a_derived_mirror_of_the_customer_model_shows_no_drift_and_exports_its_document() {
    let compiled = customers();
    let shared = from_yaml(&corpus_model("customer.yaml")).unwrap();
    check_drift(&compiled, &shared).unwrap();
    assert_eq!(to_yaml(&compiled).unwrap(), to_yaml(&shared).unwrap());
}

#[test]
fn cursors_read_each_occurrence_at_its_path() {
    let model = customers();
    let customer = model
        .entity(&EntityIdentity::new(
            Some("parallax.compatibility"),
            "Customer",
        ))
        .unwrap();
    let address = customer.value_object("address").unwrap();
    assert_eq!(
        (address.column(), address.nullable(), address.multiplicity()),
        ("address", true, Multiplicity::One)
    );
    let phones = address.value_object("phones").unwrap();
    assert_eq!(phones.path().collect::<Vec<_>>(), ["address", "phones"]);
    assert_eq!(phones.entity(), customer.identity());
    assert_eq!(
        (phones.nullable(), phones.multiplicity()),
        (false, Multiplicity::Many)
    );
    let point = address
        .value_object("geo")
        .and_then(|geo| geo.value_object("point"))
        .unwrap();
    assert_eq!(
        point.path().collect::<Vec<_>>(),
        ["address", "geo", "point"]
    );
    let lat = point.attribute("lat").unwrap();
    assert_eq!(
        (lat.neutral_type(), lat.nullable(), lat.path().count()),
        (NeutralType::Float64, true, 3)
    );
    assert_eq!(lat.entity(), customer.identity());
    assert_eq!(
        address
            .attributes()
            .map(|attribute| attribute.name())
            .collect::<Vec<_>>(),
        ["street", "city"]
    );
    assert!(address.value_object("street").is_none());
    assert!(address.attribute("geo").is_none());
}

#[expect(
    dead_code,
    reason = "the tests form models from these declarations and build no object"
)]
mod ledger {
    use parallax::prelude::*;
    use rust_decimal::Decimal;

    #[derive(ValueObject)]
    pub struct Details {
        pub code: Option<String>,
    }

    #[derive(Entity)]
    #[parallax(namespace = "parallax.compatibility", table = "ledger")]
    #[parallax(storage(document(column = "payload")), optimistic_locking(version: i32))]
    pub struct Ledger {
        #[parallax(primary_key)]
        pub id: i64,
        #[parallax(max_length = 64)]
        pub label: Option<String>,
        #[parallax(numeric(18, 2))]
        pub balance: Option<Decimal>,
        pub details: Option<Details>,
    }
}

/// The derive declares a header's version after the fields, and the shared
/// `Ledger` declares it second: an order-only difference.
#[test]
fn a_derived_ledger_differs_from_the_shared_one_only_in_its_version_position() {
    let compiled = TypedModel::builder()
        .entity::<ledger::Ledger>()
        .build()
        .unwrap();
    let shared = from_yaml(&corpus_model("document-layout.yaml")).unwrap();
    let Err(DriftError::Drift(drift)) = check_drift(compiled.domain_model(), &shared) else {
        panic!("the models differ");
    };
    let (ledger, others): (Vec<String>, Vec<String>) = drift
        .differences()
        .map(ToString::to_string)
        .partition(|difference| difference.starts_with("parallax.compatibility.Ledger"));
    assert_eq!(
        ledger,
        [
            "parallax.compatibility.Ledger  attributes order: [id, version, label, balance] shared, [id, label, balance, version] compiled"
        ]
    );
    assert!(
        others
            .iter()
            .all(|difference| difference.ends_with("missing from the compiled model")),
        "{others:?}"
    );
}

#[test]
fn drift_compares_value_objects_by_name_at_every_depth() {
    let shared =
        from_yaml(&corpus_model("customer.yaml").replacen("type: float64", "type: float32", 1))
            .unwrap();
    let Err(DriftError::Drift(drift)) = check_drift(&customers(), &shared) else {
        panic!("the models differ");
    };
    assert_eq!(
        drift.to_string(),
        "\
drift between the compiled model and the shared descriptor:
  parallax.compatibility.Customer.address.geo.elevation  type: \"float32\" shared, \"float64\" compiled"
    );
}

#[derive(ValueObject)]
pub struct Note {
    pub text: String,
}

macro_rules! many {
    ($inner:ty) => {
        Vec<$inner>
    };
}

#[derive(ValueObject)]
pub struct Tree {
    pub label: String,
    pub children: Vec<Self>,
}

/// `Self` reaches the derive inside a type macro's expansion as well.
#[derive(ValueObject)]
pub struct Chain {
    pub label: String,
    pub next: many!(Self),
}

#[derive(Entity)]
#[parallax(table = "journals")]
pub struct Journal {
    #[parallax(primary_key)]
    pub id: i64,
    pub tree: Tree,
    pub chain: Chain,
    pub notes: Vec<Note>,
    #[parallax(column = "notes")]
    pub other: Note,
}

/// Each issue as its location, code and related locations.
fn spelled(issues: &ModelIssues) -> Vec<(String, &'static str, Vec<String>)> {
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

fn refused(model: Result<TypedModel, BuildError>) -> Vec<(String, &'static str, Vec<String>)> {
    let Err(BuildError::Model(issues)) = model else {
        panic!("formation accepted the model");
    };
    spelled(&issues)
}

#[test]
fn formation_refuses_a_value_object_field_that_holds_its_own_struct() {
    assert_eq!(
        refused(TypedModel::builder().entity::<Journal>().build()),
        [
            (
                "Journal.chain.next".to_owned(),
                "value-object-containment-cycle",
                vec!["Journal.chain".to_owned()]
            ),
            (
                "Journal.other".to_owned(),
                "storage-layout-column-collision",
                vec!["Journal.notes".to_owned()]
            ),
            (
                "Journal.tree.children".to_owned(),
                "value-object-containment-cycle",
                vec!["Journal.tree".to_owned()]
            ),
        ]
    );
}

/// A rejection by the fixed resolver stops every Rule Set, so `Journal`'s
/// value-object and storage-layout issues go unreported.
#[test]
fn a_resolver_rejection_stops_every_rule_set() {
    assert_eq!(
        refused(
            TypedModel::builder()
                .entity::<Journal>()
                .entity::<Journal>()
                .build()
        ),
        [(
            "Journal".to_owned(),
            "metamodel-duplicate-entity-identity",
            Vec::new()
        )]
    );
}

pub trait Holding {
    type Payload;
}

#[derive(Entity)]
#[parallax(table = "registers")]
pub struct Register {
    #[parallax(primary_key)]
    pub id: i64,
    pub payload: <Self as Holding>::Payload,
}

impl Holding for Register {
    type Payload = Note;
}

#[test]
fn a_field_type_spelled_through_self_reads_self_as_its_entity() {
    let _: &parallax::Field<Register, Note> = &Register::FIELDS.payload;
    let model = TypedModel::builder().entity::<Register>().build().unwrap();
    let register = model
        .domain_model()
        .entity(&EntityIdentity::new(None, "Register"))
        .unwrap();
    assert!(register.value_object("payload").is_some());
}

#[derive(ValueObject)]
pub struct Outline {
    pub title: String,
    pub notes: Vec<Note>,
    pub tree: Tree,
}

#[derive(Entity)]
#[parallax(table = "books")]
pub struct Book {
    #[parallax(primary_key)]
    pub id: i64,
    pub outline: Outline,
}

/// A cycle relates the occurrences from the first that expands its shape,
/// not the occurrences above it.
#[test]
fn formation_refuses_a_value_object_cycle_below_the_top_level_at_its_path() {
    assert_eq!(
        refused(TypedModel::builder().entity::<Book>().build()),
        [(
            "Book.outline.tree.children".to_owned(),
            "value-object-containment-cycle",
            vec!["Book.outline.tree".to_owned()]
        )]
    );
}

#[derive(Entity)]
#[parallax(table = "parties")]
pub struct Party {
    #[parallax(primary_key)]
    pub id: i64,
    #[parallax(column = "contact")]
    pub faxes: String,
    #[parallax(column = "contact")]
    pub phones: Tree,
    pub emails: Tree,
}

#[derive(Entity)]
#[parallax(table = "accounts")]
pub struct Account {
    #[parallax(primary_key)]
    pub id: i64,
    pub history: Tree,
}

#[test]
fn issues_from_several_rule_sets_and_entities_are_one_canonical_sequence() {
    assert_eq!(
        refused(
            TypedModel::builder()
                .entity::<Party>()
                .entity::<Account>()
                .build()
        ),
        [
            (
                "Account.history.children".to_owned(),
                "value-object-containment-cycle",
                vec!["Account.history".to_owned()]
            ),
            (
                "Party.emails.children".to_owned(),
                "value-object-containment-cycle",
                vec!["Party.emails".to_owned()]
            ),
            (
                "Party.phones".to_owned(),
                "storage-layout-column-collision",
                vec!["Party.faxes".to_owned()]
            ),
            (
                "Party.phones.children".to_owned(),
                "value-object-containment-cycle",
                vec!["Party.phones".to_owned()]
            ),
        ]
    );
}

/// Each issue formation raised for the descriptor, as its location, code and
/// related locations.
fn descriptor_issues(text: &str) -> Vec<(String, &'static str, Vec<String>)> {
    let Err(LoadError::Model(issues)) = from_yaml(text) else {
        panic!("formation refuses the descriptor");
    };
    spelled(&issues)
}

#[test]
fn fields_of_one_name_collide_inside_an_occurrence_at_the_later_field() {
    assert_eq!(
        descriptor_issues(
            "\
entity:
  name: Customer
  table: customers
  attributes:
    - {name: id, type: int64, primaryKey: true}
  valueObjects:
    - name: address
      attributes: [{name: geo, type: string}]
      valueObjects:
        - name: geo
          attributes: [{name: lat, type: float64}]
    - name: billing
      attributes: [{name: street, type: string}, {name: street, type: string}]
"
        ),
        [
            (
                "Customer.address.geo".to_owned(),
                "metamodel-local-member-collision",
                vec!["Customer.address.geo".to_owned()]
            ),
            (
                "Customer.billing.street".to_owned(),
                "metamodel-local-member-collision",
                vec!["Customer.billing.street".to_owned()]
            ),
        ]
    );
}

#[test]
fn a_subtype_value_object_that_an_ancestor_declares_shadows_it_and_its_rendered_key() {
    assert_eq!(
        descriptor_issues(
            "\
entities:
  - name: Party
    table: parties
    inheritance: {role: root, strategy: table-per-hierarchy, tag: {column: kind}}
    attributes:
      - {name: id, type: int64, primaryKey: true}
    valueObjects:
      - name: address
        nullable: true
        attributes: [{name: city, type: string}]
  - name: Person
    inheritance: {role: concrete-subtype, parent: Party, tagValue: person}
    valueObjects:
      - name: address
        nullable: true
        column: home
        attributes: [{name: city, type: string}]
"
        ),
        [
            (
                "Person.address".to_owned(),
                "inheritance-materialization-key-collision",
                vec!["Party.address".to_owned()]
            ),
            (
                "Person.address".to_owned(),
                "inheritance-member-shadowing",
                vec!["Party.address".to_owned()]
            ),
        ]
    );
}

#[test]
fn a_document_resident_value_object_declaring_a_column_is_refused() {
    assert_eq!(
        descriptor_issues(
            "\
entity:
  name: Trip
  table: trips
  layout: {document: {column: payload}}
  attributes:
    - {name: id, type: int64, primaryKey: true}
  valueObjects:
    - name: stop
      column: stop_doc
      attributes: [{name: port, type: string}]
"
        ),
        [(
            "Trip.stop".to_owned(),
            "storage-layout-document-member-column-override",
            vec!["Trip".to_owned()]
        )]
    );
}

/// Declares a chain of value objects in which each holds the next as `next`
/// and the last holds `$field: $type`.
macro_rules! chain {
    ($field:ident: $type:ty; $last:ident) => {
        #[derive(ValueObject)]
        pub struct $last {
            pub $field: $type,
        }
    };
    ($field:ident: $type:ty; $outer:ident $inner:ident $($rest:ident)*) => {
        #[derive(ValueObject)]
        pub struct $outer {
            pub next: $inner,
        }
        chain!($field: $type; $inner $($rest)*);
    };
}

chain!(floor: String;
    Level01 Level02 Level03 Level04 Level05 Level06 Level07 Level08
    Level09 Level10 Level11 Level12 Level13 Level14 Level15 Level16
    Level17 Level18 Level19 Level20 Level21 Level22 Level23 Level24
    Level25 Level26 Level27 Level28 Level29 Level30 Level31 Level32);

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility", table = "burrow")]
pub struct Burrow {
    #[parallax(primary_key)]
    pub id: i64,
    pub tunnel: Level01,
}

#[test]
fn a_derived_value_object_32_levels_deep_round_trips_its_descriptor_through_json_and_yaml() {
    let compiled = TypedModel::builder()
        .entity::<Burrow>()
        .build()
        .unwrap()
        .domain_model()
        .clone();
    let shared = from_yaml(&corpus_model("value-object-depth-limit.yaml")).unwrap();
    check_drift(&compiled, &shared).unwrap();
    let from_yaml = from_yaml(&to_yaml(&compiled).unwrap()).unwrap();
    let from_json = from_json(&to_json(&compiled).unwrap()).unwrap();
    check_drift(&compiled, &from_yaml).unwrap();
    check_drift(&compiled, &from_json).unwrap();
}

/// An occurrence `levels` deep, each level holding the next as `next`, as a
/// JSON descriptor's value object.
fn json_chain(name: &str, levels: usize) -> String {
    let last = r#"{"name": "next", "attributes": [{"name": "floor", "type": "string"}]}"#;
    let below = (2..levels).fold(last.to_owned(), |inner, _| {
        format!(r#"{{"name": "next", "valueObjects": [{inner}]}}"#)
    });
    format!(r#"{{"name": "{name}", "valueObjects": [{below}]}}"#)
}

/// `Burrow.<occurrence>` followed by `count` `next` segments.
fn nexts(occurrence: &str, count: usize) -> String {
    format!("Burrow.{occurrence}{}", ".next".repeat(count))
}

#[test]
fn formation_refuses_only_the_first_occurrence_past_32_levels_on_each_path() {
    let descriptor = format!(
        r#"{{"entity": {{"name": "Burrow", "table": "burrow",
            "attributes": [{{"name": "id", "type": "int64", "primaryKey": true}}],
            "valueObjects": [{}, {}]}}}}"#,
        json_chain("tunnel", 40),
        json_chain("shaft", 33),
    );
    let Err(LoadError::Model(issues)) = from_json(&descriptor) else {
        panic!("formation refuses the descriptor");
    };
    assert_eq!(
        spelled(&issues),
        [
            (
                nexts("shaft", 32),
                "value-object-nesting-too-deep",
                Vec::new()
            ),
            (
                nexts("tunnel", 32),
                "value-object-nesting-too-deep",
                Vec::new()
            ),
        ]
    );
}

chain!(next: Vec<Ring01>;
    Ring01 Ring02 Ring03 Ring04 Ring05 Ring06 Ring07 Ring08 Ring09 Ring10
    Ring11 Ring12 Ring13 Ring14 Ring15 Ring16 Ring17 Ring18 Ring19 Ring20
    Ring21 Ring22 Ring23 Ring24 Ring25 Ring26 Ring27 Ring28 Ring29 Ring30
    Ring31 Ring32 Ring33 Ring34 Ring35 Ring36 Ring37 Ring38 Ring39 Ring40);

#[derive(Entity)]
#[parallax(table = "burrows")]
pub struct Warren {
    #[parallax(primary_key)]
    pub id: i64,
    pub ring: Ring01,
}

/// Forty types close their loop eight levels past the limit, so the walk
/// reports the depth at level 33 and still reaches the cycle.
#[test]
fn formation_reports_a_cycle_longer_than_the_depth_limit() {
    let at = |count: usize| format!("Warren.ring{}", ".next".repeat(count));
    assert_eq!(
        refused(TypedModel::builder().entity::<Warren>().build()),
        [
            (at(32), "value-object-nesting-too-deep", Vec::new()),
            (
                at(40),
                "value-object-containment-cycle",
                (0..40).map(at).collect()
            ),
        ]
    );
}

#[test]
fn wire_inputs_keep_a_field_s_first_place_and_its_last_value() {
    let stated = Wire::value_object()
        .set("street", "s")
        .set("city", "a")
        .set_all(
            Wire::value_object()
                .set("phones", vec![Wire::value_object().set("number", "1")])
                .set("street", "t"),
        )
        .set("city", None::<WireValueObjectInput>);
    assert_eq!(
        stated,
        Wire::value_object()
            .set("street", "t")
            .set("city", Value::Null)
            .set("phones", [Wire::value_object().set("number", "1")])
    );
    assert_ne!(
        stated,
        Wire::value_object()
            .set("city", Value::Null)
            .set("street", "t")
            .set("phones", [Wire::value_object().set("number", "1")])
    );
}
