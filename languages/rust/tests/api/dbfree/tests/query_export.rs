//! A query exported under a model selection: every way of authoring one query
//! writes its one canonical document, which reads back as the same query.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use parallax::prelude::*;
use parallax::{
    AsOf, BindingDocument, DomainModel, ErrorKind, History, Latest, ModelSelection, Numeric, Query,
    TemporalSelection, Timestamp, Wire, WireQuery, prepare_model,
};
use parallax_postgres::PostgresBinding;
use serde_json::{Value, json};

#[derive(Entity)]
#[parallax(namespace = "kennel", table = "owner")]
#[parallax(one_to_many(animals: Animal, join(id = owner_id), order_by(id)))]
#[parallax(many_to_one(favorite: Animal, join(favorite_id = id)))]
pub struct Owner {
    #[parallax(primary_key)]
    pub id: i64,
    pub name: String,
    pub favorite_id: Option<i64>,
    pub nicknames: Vec<String>,
    pub address: Address,
    pub phones: Vec<Phone>,
}

#[derive(ValueObject)]
pub struct Address {
    pub city: String,
}

#[derive(ValueObject)]
pub struct Phone {
    pub number: String,
}

#[derive(Entity)]
#[parallax(namespace = "kennel", table = "animal")]
#[parallax(strategy = table_per_hierarchy, tag(column = "kind"))]
#[parallax(variants(Cat, Dog))]
#[parallax(reverse_of(owner: Owner.animals))]
pub struct Animal {
    #[parallax(primary_key)]
    pub id: i64,
    pub owner_id: Option<i64>,
    pub name: String,
}

#[derive(Entity)]
#[parallax(namespace = "kennel", tag_value = "dog")]
pub struct Dog {
    #[parallax(parent)]
    pub animal: Animal,
    pub bark: Option<i32>,
}

#[derive(Entity)]
#[parallax(namespace = "kennel", tag_value = "cat")]
pub struct Cat {
    #[parallax(parent)]
    pub animal: Animal,
    pub indoor: Option<bool>,
}

#[derive(Entity)]
#[parallax(namespace = "kennel", table = "price", temporality = bitemporal)]
pub struct Price {
    #[parallax(primary_key)]
    pub id: i64,
    #[parallax(numeric(12, 4))]
    pub amount: Numeric,
    pub ratio: f32,
}

fn kennel() -> ModelSelection<TypedModel> {
    let model = TypedModel::builder()
        .entity::<Owner>()
        .entity::<Animal>()
        .entity::<Dog>()
        .entity::<Cat>()
        .entity::<Price>()
        .build()
        .unwrap();
    prepare_model(model, px(), "a").unwrap()
}

fn px() -> PostgresBinding {
    PostgresBinding::default().default_schema("px")
}

fn exported<M>(selection: &ModelSelection<M>, query: impl Query) -> Value {
    serde_json::to_value(selection.wire_query(query).unwrap()).unwrap()
}

fn read(document: &Value) -> WireQuery {
    serde_json::from_str(&document.to_string()).unwrap()
}

/// `document` with each integral number an integer however it is written, so
/// `2` and `2.0` compare equal and two integers only where they are one.
fn numeric(document: &Value) -> Value {
    match document {
        Value::Number(number) => number
            .as_u64()
            .map(Value::from)
            .or_else(|| number.as_i64().map(Value::from))
            .unwrap_or_else(|| {
                let float = number.as_f64().unwrap();
                let integral = format!("{float}").parse::<i64>();
                integral.map_or_else(|_| json!(float), Value::from)
            }),
        Value::Array(items) => items.iter().map(numeric).collect(),
        Value::Object(fields) => fields
            .iter()
            .map(|(name, value)| (name.clone(), numeric(value)))
            .collect(),
        scalar => scalar.clone(),
    }
}

/// Each Object Query `value` states under an `objectQuery` key, at any depth.
fn object_queries(value: &Value) -> Vec<&Value> {
    match value {
        Value::Object(fields) => fields
            .iter()
            .flat_map(|(name, value)| {
                (name == "objectQuery")
                    .then_some(value)
                    .into_iter()
                    .chain(object_queries(value))
            })
            .collect(),
        Value::Array(items) => items.iter().flat_map(object_queries).collect(),
        _ => Vec::new(),
    }
}

fn compatibility() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../../core/compatibility")
}

fn yaml(path: &Path) -> Value {
    let document = parallax_yaml_json::parse_yaml(&fs::read_to_string(path).unwrap()).unwrap();
    serde_json::from_str(&parallax_yaml_json::to_json(&document).unwrap()).unwrap()
}

/// Each corpus case of one model, by its file name.
fn cases() -> impl Iterator<Item = (String, Value)> {
    let mut files: Vec<_> = fs::read_dir(compatibility().join("cases"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    files.sort();
    files
        .into_iter()
        .map(|path| {
            (
                path.file_name().unwrap().to_string_lossy().into_owned(),
                yaml(&path),
            )
        })
        .filter(|(_, case)| case["model"].is_string())
}

/// The selection of `case`'s model placed by the binding it states.
fn selected(case: &Value) -> ModelSelection<DomainModel> {
    let model = compatibility().join(case["model"].as_str().unwrap());
    let model = parallax_descriptor::from_yaml(&fs::read_to_string(model).unwrap()).unwrap();
    let binding = case["binding"].get("postgres").map_or_else(px, |document| {
        let document: BindingDocument = serde_json::from_str(&document.to_string()).unwrap();
        PostgresBinding::try_from(document).unwrap()
    });
    prepare_model(model, binding, "corpus").unwrap()
}

#[test]
fn documents_compare_alike_only_where_their_numbers_are_one() {
    assert_eq!(numeric(&json!([2, 2.0, -3.0])), json!([2, 2, -3]));
    assert_eq!(numeric(&json!(2.5)), json!(2.5));
    let digits = [9_007_199_254_740_992_i64, 9_007_199_254_740_993].map(|id| numeric(&json!(id)));
    assert_ne!(digits[0], digits[1]);
}

#[test]
fn every_object_query_the_corpus_states_is_its_own_canonical_document() {
    let mut unbound = HashMap::new();
    let (mut accepted, mut rejected) = (0, 0);
    for (name, case) in cases() {
        let queries = object_queries(&case);
        if queries.is_empty() {
            continue;
        }
        let bound = case["binding"].is_object().then(|| selected(&case));
        let selection = bound.as_ref().unwrap_or_else(|| {
            unbound
                .entry(case["model"].to_string())
                .or_insert_with(|| selected(&case))
        });
        for document in queries {
            let query = read(document);
            assert_eq!(
                &serde_json::to_value(&query).unwrap(),
                document,
                "{name} written unresolved"
            );
            if case["shape"] == "rejected" {
                let refused = selection.wire_query(query).unwrap_err();
                assert_eq!(refused.code(), case["then"]["rejectedRule"], "{name}");
                rejected += 1;
            } else {
                let canonical = exported(selection, query);
                assert_eq!(numeric(&canonical), numeric(document), "{name}");
                accepted += 1;
            }
        }
    }
    assert!(accepted > 600 && rejected > 30, "{accepted} {rejected}");
}

#[test]
fn each_equivalent_encoding_a_case_states_exports_the_document_it_repeats() {
    let names_tx = |document: &Value| document["temporal"].get("transaction-time").is_some();
    let mut encodings = 0;
    for (name, case) in cases() {
        let Some(equivalent) = case["when"]["equivalentEncodings"].as_array() else {
            continue;
        };
        let selection = selected(&case);
        let document = &case["when"]["objectQuery"];
        for encoding in equivalent {
            if names_tx(encoding) == names_tx(document) {
                assert_eq!(&exported(&selection, read(encoding)), document, "{name}");
                encodings += 1;
            } else {
                let refused = selection.wire_query(read(encoding)).unwrap_err();
                assert_eq!(
                    refused.code(),
                    "temporal-read-dimension-selection-cardinality",
                    "{name}: a document takes no default its author's form would"
                );
            }
        }
    }
    assert!(encodings > 5, "{encodings}");
}

#[test]
fn a_document_is_spelled_canonically_whatever_names_order_and_numbers_it_was_authored_in() {
    let selection = kennel();
    let authored = json!({
        "target": "Animal",
        "narrowTo": ["Dog", "kennel.Cat"],
        "predicate": { "and": { "operands": [
            { "eq": { "path": "Animal.id", "value": 1.0 } },
            { "eq": { "path": "Animal.id", "value": 1 } },
            { "narrow": { "to": ["Dog"], "operand": {
                "greaterThan": { "path": "Dog.bark", "value": 3 } } } },
            { "in": { "path": "Animal.id", "values": [3, 1, 3] } },
        ] } },
        "orderBy": [
            { "attr": "Animal.name" },
            { "attr": "Animal.id", "direction": "asc", "nulls": "last" },
        ],
        "limit": 5.0,
        "includes": [
            { "appliesTo": ["Dog", "Cat"], "segments": [{ "rel": "Animal.owner" }] },
            { "segments": [{ "rel": "Animal.owner" }] },
            { "segments": [
                { "rel": "Animal.owner" },
                { "rel": "Owner.favorite", "narrowTo": ["Dog", "Cat"] },
            ] },
            { "segments": [{ "rel": "Animal.owner" }, { "rel": "Owner.favorite" }] },
            { "segments": [{ "rel": "kennel.Animal.owner" }] },
        ],
    });
    let canonical = json!({
        "target": "kennel.Animal",
        "narrowTo": ["kennel.Cat", "kennel.Dog"],
        "predicate": { "and": { "operands": [
            { "eq": { "path": "kennel.Animal.id", "value": 1 } },
            { "eq": { "path": "kennel.Animal.id", "value": 1 } },
            { "narrow": { "to": ["kennel.Dog"], "operand": {
                "greaterThan": { "path": "kennel.Dog.bark", "value": 3 } } } },
            { "in": { "path": "kennel.Animal.id", "values": [3, 1, 3] } },
        ] } },
        "orderBy": [
            { "attr": "kennel.Animal.name" },
            { "attr": "kennel.Animal.id", "direction": "asc", "nulls": "last" },
        ],
        "limit": 5,
        "includes": [
            {
                "appliesTo": ["kennel.Cat", "kennel.Dog"],
                "segments": [{ "rel": "kennel.Animal.owner" }],
            },
            { "segments": [{ "rel": "kennel.Animal.owner" }, { "rel": "kennel.Owner.favorite" }] },
            { "segments": [
                { "rel": "kennel.Animal.owner" },
                { "rel": "kennel.Owner.favorite", "narrowTo": ["kennel.Cat", "kennel.Dog"] },
            ] },
        ],
    });
    assert_eq!(exported(&selection, read(&authored)), canonical);
    assert_eq!(exported(&selection, read(&canonical)), canonical);
}

#[test]
fn a_typed_query_a_wire_query_and_a_document_of_one_query_export_alike() {
    let selection = kennel();
    let by_name = json!({
        "target": "kennel.Owner",
        "predicate": { "eq": { "path": "kennel.Owner.name", "value": "Ada" } },
    });
    assert_eq!(
        exported(&selection, Owner::filter(|o| o.name.eq("Ada"))),
        by_name
    );
    assert_eq!(
        exported(&selection, Wire::query("Owner").eq("name", "Ada")),
        by_name
    );
    let among = json!({
        "target": "kennel.Dog",
        "predicate": { "in": { "path": "kennel.Animal.id", "values": [2, 1] } },
    });
    assert_eq!(
        exported(&selection, Dog::filter(|d| d.id.is_in([2_i64, 1]))),
        among
    );
    assert_eq!(
        exported(
            &selection,
            Wire::query("kennel.Dog").is_in("id", [2_i64, 1])
        ),
        among,
        "a path names the entity that declares its field"
    );
}

#[test]
fn each_typed_predicate_exports_the_node_and_the_scoped_paths_it_reads() {
    let selection = kennel();
    let predicate = |query| exported(&selection, query)["predicate"].clone();
    for (query, node) in [
        (Owner::all(), json!({ "true": {} })),
        (
            Owner::filter(|o| {
                o.favorite_id
                    .is_null()
                    .and(o.name.ignoring_case().like("a%"))
            }),
            json!({ "and": { "operands": [
                { "isNull": { "path": "kennel.Owner.favoriteId" } },
                { "like": {
                    "path": "kennel.Owner.name", "value": "a%", "caseInsensitive": true,
                } },
            ] } }),
        ),
        (
            Owner::filter(|o| o.id.between(1, 9).not()),
            json!({ "not": { "operand": {
                "between": { "path": "kennel.Owner.id", "lower": 1, "upper": 9 } } } }),
        ),
        (
            Owner::filter(|o| {
                o.id.gt(1)
                    .or(o.id.lt(0))
                    .and(o.address.city.starts_with("O"))
            }),
            json!({ "and": { "operands": [
                { "group": { "operand": { "or": { "operands": [
                    { "greaterThan": { "path": "kennel.Owner.id", "value": 1 } },
                    { "lessThan": { "path": "kennel.Owner.id", "value": 0 } },
                ] } } } },
                { "startsWith": { "path": "kennel.Owner.address.city", "value": "O" } },
            ] } }),
        ),
        (
            Owner::filter(|o| o.nicknames.any(|name| name.eq("Lovelace"))),
            json!({ "any": {
                "path": "kennel.Owner.nicknames", "where": { "eq": { "value": "Lovelace" } } } }),
        ),
        (
            Owner::filter(|o| o.phones.none(|phone| phone.number.eq("1"))),
            json!({ "none": {
                "path": "kennel.Owner.phones",
                "where": { "eq": { "path": "number", "value": "1" } } } }),
        ),
        (
            Owner::filter(|o| o.animals().all(|animal| animal.name.eq("Rex"))),
            json!({ "all": {
                "path": "kennel.Owner.animals",
                "where": { "eq": { "path": "name", "value": "Rex" } } } }),
        ),
        (
            Owner::filter(|o| o.favorite().not_exists()),
            json!({ "notExists": { "path": "kennel.Owner.favorite" } }),
        ),
        (
            Owner::filter(|o| o.favorite().is_a_where::<Dog>(|dog| dog.bark.gt(3))),
            json!({ "narrow": {
                "path": "kennel.Owner.favorite", "to": ["kennel.Dog"],
                "operand": { "greaterThan": { "path": "bark", "value": 3 } } } }),
        ),
    ] {
        assert_eq!(predicate(query), node);
    }
}

#[test]
fn a_typed_query_exports_only_the_ordering_and_the_guards_its_author_states() {
    let selection = kennel();
    let query = Animal::all()
        .order_by(|a| (a.name.desc(), a.owner_id.asc().nulls_first()))
        .limit(3)
        .include(|a| a.owner().animals())
        .include(AnimalFields::owner)
        .include_for::<Animal>(|a| a.owner().favorite())
        .include_for::<Dog>(|d| d.owner().favorite().narrow::<Cat>());
    let document = exported(&selection, query);
    assert_eq!(
        document,
        json!({
            "target": "kennel.Animal",
            "predicate": { "true": {} },
            "orderBy": [
                { "attr": "kennel.Animal.name", "direction": "desc" },
                { "attr": "kennel.Animal.ownerId", "direction": "asc", "nulls": "first" },
            ],
            "limit": 3,
            "includes": [
                { "segments": [
                    { "rel": "kennel.Animal.owner" }, { "rel": "kennel.Owner.animals" } ] },
                { "segments": [
                    { "rel": "kennel.Animal.owner" }, { "rel": "kennel.Owner.favorite" } ] },
                { "appliesTo": ["kennel.Dog"], "segments": [
                    { "rel": "kennel.Animal.owner" },
                    { "rel": "kennel.Owner.favorite", "narrowTo": ["kennel.Cat"] } ] },
            ],
        })
    );
    assert_eq!(exported(&selection, read(&document)), document);
}

#[test]
fn a_guard_naming_a_queried_position_no_concrete_is_below_is_refused_as_empty() {
    /// A position the model composes no concrete subtype below.
    #[derive(Entity)]
    #[parallax(namespace = "kennel", role = abstract_subtype)]
    struct Exotic {
        #[parallax(parent)]
        pub animal: Animal,
        pub permit: Option<i64>,
    }
    let model = TypedModel::builder()
        .entity::<Owner>()
        .entity::<Animal>()
        .entity::<Dog>()
        .entity::<Cat>()
        .entity::<Exotic>()
        .build()
        .unwrap();
    let selection = prepare_model(model, px(), "a").unwrap();
    let refused = selection
        .wire_query(Exotic::all().include_for::<Exotic>(|e| e.owner()))
        .unwrap_err();
    assert_eq!(refused.code(), "narrow-empty-effective-set");
}

/// A model where the root `Order` has no namespace and shares its name with
/// `sales.Order`, so no reference spells it.
fn homonyms() -> ModelSelection<TypedModel> {
    mod sales {
        use parallax::prelude::*;

        #[derive(Entity)]
        #[parallax(namespace = "sales", table = "sales_order")]
        pub struct Order {
            #[parallax(primary_key)]
            pub id: i64,
        }
    }
    let model = TypedModel::builder()
        .entity::<Buyer>()
        .entity::<Order>()
        .entity::<Rush>()
        .entity::<sales::Order>()
        .build()
        .unwrap();
    prepare_model(model, px(), "a").unwrap()
}

#[derive(Entity)]
#[parallax(table = "buyer")]
#[parallax(one_to_many(orders: Order, join(id = buyer_id), order_by(id)))]
pub struct Buyer {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "orders", strategy = table_per_hierarchy, tag(column = "kind"))]
#[parallax(variants(Rush))]
#[parallax(reverse_of(buyer: Buyer.orders))]
pub struct Order {
    #[parallax(primary_key)]
    pub id: i64,
    pub buyer_id: i64,
}

#[derive(Entity)]
#[parallax(tag_value = "rush")]
pub struct Rush {
    #[parallax(parent)]
    pub order: Order,
    pub fee: Option<i64>,
}

#[test]
fn a_query_naming_an_entity_no_reference_spells_has_no_document() {
    let selection = homonyms();
    for (clause, query) in [
        ("the target", selection.wire_query(Order::all())),
        (
            "a path its ancestor declares",
            selection.wire_query(Rush::filter(|r| r.id.eq(1))),
        ),
        (
            "a sort key",
            selection.wire_query(Rush::all().order_by(|r| r.id.asc())),
        ),
        (
            "an include",
            selection.wire_query(Rush::all().include(|r| r.buyer())),
        ),
        (
            "a later segment of an include",
            selection.wire_query(read(&json!({
                "target": "Buyer",
                "predicate": { "true": {} },
                "includes": [{ "segments": [
                    { "rel": "Buyer.orders" }, { "rel": "Rush.buyer" } ] }],
            }))),
        ),
    ] {
        let refused = query.err().unwrap_or_else(|| panic!("{clause} is spelled"));
        assert_eq!(refused.kind(), ErrorKind::Usage, "{clause}");
        assert_eq!(
            refused.code(),
            "reference-ambiguous-entity-name",
            "{clause}"
        );
    }
    let spelled = exported(&selection, Rush::filter(|r| r.fee.eq(1)));
    assert_eq!(spelled["predicate"]["eq"]["path"], "Rush.fee");
    let invalid = selection.wire_query(Rush::filter(|r| r.id.eq(1)).limit(0));
    assert_eq!(
        invalid.unwrap_err().code(),
        "query-clause-invalid",
        "a query no read admits names the read's refusal"
    );
}

fn wire_prices(valid: impl TemporalSelection, tx: impl TemporalSelection) -> WireQuery {
    Wire::query("Price").valid_time(valid).tx_time(tx)
}

#[test]
fn an_export_names_the_selection_of_each_dimension_its_entity_declares() {
    let selection = kennel();
    let june: Timestamp = "2024-06-01T00:00:00Z".parse().unwrap();
    let july: Timestamp = "2024-07-01T00:00:00.500Z".parse().unwrap();
    let temporal = |query| exported(&selection, query)["temporal"].clone();
    let instant = |at: Timestamp| json!(at.to_string());
    assert_eq!(
        temporal(Price::all().valid_time(AsOf(june))),
        json!({
            "valid-time": { "asOf": instant(june) }, "transaction-time": { "asOf": "latest" },
        }),
        "an unselected Transaction Time reads the latest"
    );
    let scanned = json!({
        "valid-time": { "asOfRange": { "start": instant(june), "end": instant(july) } },
        "transaction-time": { "history": {} },
    });
    assert_eq!(
        temporal(Price::all().valid_time(june..july).tx_time(History)),
        scanned
    );
    assert_eq!(
        exported(&selection, wire_prices(june..july, History))["temporal"],
        scanned
    );
    let document = exported(&selection, wire_prices(Latest, AsOf(july)));
    assert_eq!(
        exported(&selection, read(&document)),
        document,
        "each instant keeps the microseconds it was written with"
    );
    assert_eq!(
        exported(&selection, Owner::all()).get("temporal"),
        None,
        "an entity with no As-Of Axis names no selection"
    );
}

#[test]
fn a_literal_exports_in_its_field_s_canonical_form() {
    let selection = kennel();
    let operand = |query| exported(&selection, query)["predicate"]["eq"]["value"].clone();
    let priced = |amount: &str| {
        let amount: Numeric = amount.parse().unwrap();
        Price::filter(|p| p.amount.eq(amount)).valid_time(Latest)
    };
    assert_eq!(operand(priced("12.5")), json!("12.5000"));
    let ratio = |ratio: f32| Price::filter(|p| p.ratio.eq(ratio)).valid_time(Latest);
    assert_eq!(operand(ratio(0.1)), json!(0.1));
    let text = serde_json::to_string(&selection.wire_query(ratio(0.1)).unwrap()).unwrap();
    assert!(text.contains(r#""value":0.1}"#), "{text}");
}

#[test]
fn a_string_match_keeps_whether_its_author_states_its_case_sensitivity() {
    let selection = kennel();
    for stated in [None, Some(false), Some(true)] {
        let matching = |path: Option<&str>| {
            let mut node = json!({ "value": "a" });
            if let Some(path) = path {
                node["path"] = json!(path);
            }
            if let Some(stated) = stated {
                node["caseInsensitive"] = json!(stated);
            }
            json!({ "startsWith": node })
        };
        for predicate in [
            matching(Some("kennel.Owner.name")),
            json!({ "any": { "path": "kennel.Owner.nicknames", "where": matching(None) } }),
        ] {
            let document = json!({ "target": "kennel.Owner", "predicate": predicate });
            let query = read(&document);
            assert_eq!(serde_json::to_value(&query).unwrap(), document);
            assert_eq!(exported(&selection, query), document);
        }
    }
}

#[test]
fn a_limit_exports_and_reads_back_whatever_count_it_is() {
    let selection = kennel();
    let document = exported(&selection, Owner::all().limit(u64::MAX));
    assert_eq!(document["limit"], json!(u64::MAX));
    assert_eq!(exported(&selection, read(&document)), document);
}

#[test]
fn a_changed_predicate_exports_another_document_though_it_selects_the_same_rows() {
    let selection = kennel();
    let one = exported(&selection, Owner::filter(|o| o.id.eq(1)));
    for same_rows in [
        Owner::filter(|o| o.id.is_in([1_i64])),
        Owner::filter(|o| o.id.eq(1).and(o.id.eq(1))),
        Owner::filter(|o| o.id.ne(1).not()),
    ] {
        assert_ne!(exported(&selection, same_rows), one);
    }
}

#[test]
fn a_selection_that_does_not_admit_a_query_refuses_its_export_as_its_read_would() {
    #[derive(Entity)]
    #[parallax(table = "stray")]
    struct Stray {
        #[parallax(primary_key)]
        pub id: i64,
    }
    let selection = kennel();
    let refusals = [
        selection.wire_query(Stray::all()),
        selection.wire_query(Wire::query("Stray")),
        selection.wire_query(Wire::query("Owner").eq("id", "one")),
        selection.wire_query(Wire::query("Owner").eq("shoe", 1_i64)),
        selection.wire_query(Owner::all().limit(0)),
        selection.wire_query(read(
            &json!({ "target": "Price", "predicate": { "true": {} } }),
        )),
        selection.wire_query(Wire::query("Owner").tx_time(History)),
    ]
    .map(|refused| {
        let refused = refused.unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::Usage);
        refused.code()
    });
    assert_eq!(
        refusals,
        [
            "entity-type-not-in-model",
            "entity-not-in-model",
            "operand-invalid",
            "path-unknown-member",
            "query-clause-invalid",
            "temporal-read-dimension-selection-cardinality",
            "temporal-read-dimension-selection-cardinality",
        ]
    );
}

#[test]
fn a_query_authored_by_its_methods_has_no_document_before_a_model_resolves_it() {
    let written =
        |query: &WireQuery| serde_json::to_string(query).map_err(|error| error.to_string());
    let fluent = Wire::query("Owner");
    let document = read(&json!({ "target": "Owner", "predicate": { "true": {} } }));
    for query in [&fluent, &document.clone().eq("id", 1_i64)] {
        let refused = written(query).unwrap_err();
        assert!(refused.contains("ModelSelection::wire_query"), "{refused}");
    }
    assert!(written(&document).is_ok());
    assert!(written(&kennel().wire_query(fluent).unwrap()).is_ok());
}

#[test]
fn a_literal_no_serialized_number_holds_is_refused_rather_than_rounded() {
    let literal = |digits: &str| {
        let document = format!(
            r#"{{"target":"Owner","predicate":{{"eq":{{"path":"Owner.id","value":{digits}}}}}}}"#
        );
        let digits_kept = parallax_yaml_json::parse_yaml(&document).unwrap();
        let query: WireQuery = parallax_yaml_json::from_value(&digits_kept).unwrap();
        (document, serde_json::to_string(&query))
    };
    for (digits, exact) in [
        ("-7", "-7"),
        ("2.5", "2.5"),
        ("562949953421312.2", "562949953421312.2"),
        ("9223372036854775807", "9223372036854775807"),
        ("18446744073709551615", "18446744073709551615"),
        ("9007199254740993.0", "9007199254740993"),
        ("9007199254740993e0", "9007199254740993"),
        ("1844674407370955161.5e1", "18446744073709551615"),
    ] {
        let (document, written) = literal(digits);
        let written = written.unwrap_or_else(|refused| panic!("{document}: {refused}"));
        assert!(
            written.contains(&format!(r#""value":{exact}}}"#)),
            "{document}: {written}"
        );
    }
    for digits in ["0.12345678901234567890123", "562949953421312.3"] {
        let refused = literal(digits).1.unwrap_err().to_string();
        assert!(refused.contains("holds more digits"), "{digits}: {refused}");
    }
}
