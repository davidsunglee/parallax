use parallax::prelude::*;
use parallax::{DomainModel, ModelIssues};
use parallax_descriptor::{
    DescriptorError, DriftError, LoadError, PathSegment, Violations, check_drift, from_json,
    from_yaml, to_json, to_yaml,
};

#[derive(Entity)]
#[parallax(namespace = "sales", table = "products")]
#[parallax(index("products_sku", attributes(sku), unique))]
pub struct Product {
    #[parallax(primary_key)]
    pub id: i64,
    #[parallax(name = "stockCode", max_length = 20)]
    pub sku: String,
    #[parallax(column = "bin_no", read_only)]
    pub bin_number: i32,
}

#[derive(Entity)]
#[parallax(table = "rates", persistence = read_only)]
pub struct Rate {
    #[parallax(primary_key)]
    pub code: String,
}

const SHARED_YAML: &str = "\
entities:
  - name: Rate
    table: rates
    persistence: read-only
    attributes:
      - { name: code, type: string, primaryKey: true }
  - name: Product
    namespace: sales
    table: products
    attributes:
      - { name: id, type: int64, primaryKey: true }
      - { name: stockCode, type: string, maxLength: 20 }
      - { name: binNumber, type: int32, column: bin_no, readOnly: true }
    indices:
      - { name: products_sku, attributes: [stockCode], unique: true }
";

const SHARED_JSON: &str = r#"{
  "entities": [
    {"name": "Product", "namespace": "sales", "table": "products",
     "attributes": [
       {"name": "id", "type": "int64", "primaryKey": true},
       {"name": "stockCode", "type": "string", "maxLength": 20},
       {"name": "binNumber", "type": "int32", "column": "bin_no", "readOnly": true}],
     "indices": [{"name": "products_sku", "attributes": ["stockCode"], "unique": true}]},
    {"name": "Rate", "table": "rates", "persistence": "read-only",
     "attributes": [{"name": "code", "type": "string", "primaryKey": true}]}
  ]
}"#;

/// The same model with every default the canonical form omits spelled out.
const VERBOSE_YAML: &str = "\
entities:
  - name: Product
    namespace: sales
    table: products
    persistence: read-write
    attributes:
      - { name: id, type: int64, column: id, primaryKey: true, nullable: false }
      - { name: stockCode, type: string, column: stock_code, maxLength: 20, readOnly: false }
      - { name: binNumber, type: int32, column: bin_no, readOnly: true }
    indices:
      - { name: products_sku, attributes: [stockCode], unique: true }
  - name: Rate
    table: rates
    persistence: read-only
    indices: []
    attributes:
      - { name: code, type: string, primaryKey: true }
";

fn compiled() -> DomainModel {
    TypedModel::builder()
        .entity::<Product>()
        .entity::<Rate>()
        .build()
        .unwrap()
        .domain_model()
        .clone()
}

#[test]
fn a_derived_model_and_its_descriptor_show_no_drift() {
    let compiled = compiled();
    for shared in [SHARED_YAML, VERBOSE_YAML] {
        check_drift(&compiled, &from_yaml(shared).unwrap()).unwrap();
    }
    check_drift(&compiled, &from_json(SHARED_JSON).unwrap()).unwrap();
}

#[test]
fn export_is_canonical_byte_stable_and_reingests_without_drift() {
    let compiled = compiled();
    let verbose = from_yaml(VERBOSE_YAML).unwrap();
    let yaml = to_yaml(&compiled).unwrap();
    let json = to_json(&compiled).unwrap();
    assert_eq!(yaml, to_yaml(&compiled).unwrap());
    assert_eq!(json, to_json(&compiled).unwrap());
    assert_eq!(yaml, to_yaml(&verbose).unwrap());
    assert_eq!(json, to_json(&verbose).unwrap());
    check_drift(&compiled, &from_yaml(&yaml).unwrap()).unwrap();
    check_drift(&compiled, &from_json(&json).unwrap()).unwrap();
}

#[test]
fn a_one_entity_model_exports_the_single_entity_form() {
    let rate = TypedModel::builder().entity::<Rate>().build().unwrap();
    assert_eq!(
        to_yaml(rate.domain_model()).unwrap(),
        "\
entity:
  name: Rate
  table: rates
  persistence: read-only
  attributes:
    - name: code
      type: string
      primaryKey: true
"
    );
}

#[test]
fn drift_reports_every_difference_by_entity_and_member() {
    let shared = from_yaml(
        "\
entities:
  - name: Product
    namespace: sales
    table: products
    persistence: read-only
    attributes:
      - { name: stockCode, type: string, maxLength: 30 }
      - { name: id, type: int64, primaryKey: true }
      - { name: note, type: string }
    indices:
      - { name: products_sku, attributes: [stockCode, id] }
  - name: Category
    namespace: sales
    table: categories
    attributes:
      - { name: id, type: int64, primaryKey: true }
",
    )
    .unwrap();
    let Err(DriftError::Drift(drift)) = check_drift(&compiled(), &shared) else {
        panic!("the models differ");
    };
    assert_eq!(drift.differences().len(), 9);
    assert_eq!(
        drift.to_string(),
        "\
drift between the compiled model and the shared descriptor:
  Rate  missing from the shared descriptor
  sales.Product.stockCode  maxLength: 30 shared, 20 compiled
  sales.Product.binNumber  missing from the shared descriptor
  sales.Product.note  missing from the compiled model
  sales.Product  attributes order: [stockCode, id] shared, [id, stockCode] compiled
  sales.Product.products_sku  attributes[1]: \"id\" shared, absent compiled
  sales.Product.products_sku  unique: absent shared, true compiled
  sales.Product  persistence: \"read-only\" shared, absent compiled
  sales.Category  missing from the compiled model"
    );
    let error: &dyn std::error::Error = &DriftError::Drift(drift.clone());
    assert_eq!(error.to_string(), drift.to_string());
    assert!(error.source().is_some());
}

#[test]
fn drift_matches_an_omitted_list_by_name_and_quotes_text_values() {
    let shared = from_yaml(
        "\
entities:
  - name: Rate
    table: rates
    persistence: read-only
    attributes:
      - { name: code, type: string, primaryKey: true }
    indices:
      - { name: rates_code, attributes: [code] }
  - name: Product
    namespace: sales
    table: products
    attributes:
      - { name: id, type: int64, primaryKey: true }
      - { name: stockCode, type: string, maxLength: 20, column: absent }
      - { name: binNumber, type: int32, column: bin_no, readOnly: true }
",
    )
    .unwrap();
    let Err(DriftError::Drift(drift)) = check_drift(&compiled(), &shared) else {
        panic!("the models differ");
    };
    assert_eq!(
        drift.to_string(),
        "\
drift between the compiled model and the shared descriptor:
  Rate.rates_code  missing from the compiled model
  sales.Product.stockCode  column: \"absent\" shared, absent compiled
  sales.Product.products_sku  missing from the shared descriptor"
    );
}

#[test]
fn an_integral_float_is_a_max_length() {
    let model = from_json(
        r#"{"entity": {"name": "Note", "table": "notes", "attributes": [
            {"name": "id", "type": "int64", "primaryKey": true},
            {"name": "body", "type": "string", "maxLength": 50.0}]}}"#,
    )
    .unwrap();
    let note = model.entities().next().unwrap();
    assert_eq!(note.attribute("body").unwrap().max_length(), Some(50));
}

#[derive(Entity)]
#[parallax(table = "memos")]
pub struct Memo {
    #[parallax(primary_key)]
    pub id: i64,
    #[parallax(max_length = 2147483647)]
    pub body: String,
}

#[test]
fn the_largest_max_length_is_the_largest_i32_in_both_frontends() {
    let model = from_yaml(
        "\
entity:
  name: Memo
  table: memos
  attributes:
    - { name: id, type: int64, primaryKey: true }
    - { name: body, type: string, maxLength: 2147483647 }
",
    )
    .unwrap();
    let compiled = TypedModel::builder().entity::<Memo>().build().unwrap();
    check_drift(compiled.domain_model(), &model).unwrap();
    let memo = model.entities().next().unwrap();
    assert_eq!(
        memo.attribute("body").unwrap().max_length(),
        Some(2_147_483_647)
    );
}

fn violations(violations: &Violations) -> Vec<(String, &'static str)> {
    violations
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
        .collect()
}

#[test]
fn every_invalid_type_spelling_is_one_value_violation() {
    let refused = from_yaml(
        "\
entity:
  name: Ledger
  table: ledger
  attributes:
    - { name: id, type: int64, primaryKey: true }
    - { name: amount, type: 'numeric(2,5)' }
    - { name: fee, type: 'numeric(09,2)' }
    - { name: rate, type: 'numeric(0,9)' }
    - { name: total, type: 'numeric(99999999999,2)' }
",
    )
    .unwrap_err();
    let LoadError::Descriptor(refused) = refused else {
        panic!("an ingestion refusal");
    };
    assert_eq!(refused.code(), "descriptor-value-invalid");
    assert!(std::error::Error::source(&refused).is_none());
    let DescriptorError::Value(found) = &refused else {
        panic!("a value-phase refusal");
    };
    assert_eq!(
        violations(found),
        (1..=4)
            .map(|index| (
                format!("entity/attributes/{index}/type"),
                "type-spelling-invalid"
            ))
            .collect::<Vec<_>>()
    );
    let written = refused.to_string();
    let lines: Vec<&str> = written.lines().collect();
    assert_eq!(lines.len(), 5);
    assert_eq!(lines[0], "descriptor-value-invalid:");
    assert!(lines[1].starts_with("  $.entity.attributes[1].type type-spelling-invalid: "));
}

fn model_issues(refused: &LoadError) -> &ModelIssues {
    let LoadError::Model(issues) = refused else {
        panic!("a formation refusal");
    };
    issues
}

#[test]
fn formation_issues_arrive_in_their_own_arm() {
    let refused = from_yaml(
        "\
entity:
  name: Person
  table: person
  attributes:
    - { name: id, type: int64, primaryKey: true }
    - { name: name, type: string }
    - { name: name, type: string }
  indices:
    - { name: person_pk, attributes: [name] }
    - { name: person_name, attributes: [name, name, nickname] }
",
    )
    .unwrap_err();
    let found: Vec<(String, &str, Vec<String>)> = model_issues(&refused)
        .iter()
        .map(|issue| {
            (
                issue.location().to_string(),
                issue.code(),
                issue.related().iter().map(ToString::to_string).collect(),
            )
        })
        .collect();
    let related = |name: &str| vec![name.to_owned()];
    assert_eq!(
        found,
        [
            (
                "Person.name".to_owned(),
                "metamodel-local-member-collision",
                related("Person.name")
            ),
            (
                "Person.person_name".to_owned(),
                "metamodel-index-attribute-duplicate",
                related("Person.name")
            ),
            (
                "Person.person_name".to_owned(),
                "metamodel-index-attribute-missing",
                related("Person.nickname")
            ),
            (
                "Person.person_pk".to_owned(),
                "metamodel-index-identity-duplicate",
                vec![]
            ),
        ]
    );
    assert!(refused.to_string().starts_with("model refused, 4 issues:"));
    let source = std::error::Error::source(&refused).and_then(|source| source.downcast_ref());
    assert!(std::ptr::eq(source.unwrap(), model_issues(&refused)));
}

#[test]
fn the_derived_index_is_checked_for_repeated_key_components() {
    let refused = from_yaml(
        "\
entity:
  name: Person
  table: person
  attributes:
    - { name: id, type: int64, primaryKey: true }
    - { name: id, type: int64, primaryKey: true }
",
    )
    .unwrap_err();
    let found: Vec<(String, &str)> = model_issues(&refused)
        .iter()
        .map(|issue| (issue.location().to_string(), issue.code()))
        .collect();
    assert_eq!(
        found,
        [
            ("Person".to_owned(), "metamodel-primary-key-multiple"),
            ("Person.id".to_owned(), "metamodel-local-member-collision"),
            (
                "Person.person_pk".to_owned(),
                "metamodel-index-attribute-duplicate"
            ),
        ]
    );
}

#[test]
fn an_ingestion_refusal_arrives_as_its_descriptor_error() {
    let refused = from_json("{\"entity\": ").unwrap_err();
    let LoadError::Descriptor(error) = &refused else {
        panic!("an ingestion refusal");
    };
    assert_eq!(error.code(), "descriptor-invalid-syntax");
    assert!(
        error
            .to_string()
            .starts_with("descriptor-invalid-syntax: json syntax error")
    );
    assert!(std::error::Error::source(error).is_some());
    assert_eq!(refused.to_string(), error.to_string());
    let source = std::error::Error::source(&refused).and_then(|source| source.downcast_ref());
    assert!(std::ptr::eq(source.unwrap(), error));
}
