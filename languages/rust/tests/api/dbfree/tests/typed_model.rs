use parallax::prelude::*;
use parallax::{EntityIdentity, ModelIssues, NeutralType, PersistenceMode};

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

fn issues(issues: &ModelIssues) -> Vec<(String, &'static str)> {
    issues
        .iter()
        .map(|issue| (issue.location().to_string(), issue.code()))
        .collect()
}

#[test]
fn a_derived_entity_forms_with_its_declared_facts() {
    let typed = TypedModel::builder()
        .entity::<Rate>()
        .entity::<Product>()
        .build()
        .unwrap();
    let model = typed.domain_model();
    let identities: Vec<String> = model
        .entities()
        .map(|entity| entity.identity().to_string())
        .collect();
    assert_eq!(identities, ["Rate", "sales.Product"]);

    let product = model
        .entity(&EntityIdentity::new(Some("sales"), "Product"))
        .unwrap();
    assert_eq!(product.table(), Some("products"));
    assert_eq!(product.persistence(), PersistenceMode::ReadWrite);
    assert_eq!(product.primary_key().name(), "id");
    let attributes: Vec<_> = product
        .attributes()
        .map(|attribute| {
            (
                attribute.name(),
                attribute.column(),
                attribute.neutral_type(),
                attribute.is_primary_key(),
                attribute.read_only(),
                attribute.max_length(),
                attribute.nullable(),
            )
        })
        .collect();
    assert_eq!(
        attributes,
        [
            ("id", "id", NeutralType::Int64, true, false, None, false),
            (
                "stockCode",
                "stock_code",
                NeutralType::String,
                false,
                false,
                Some(20),
                false
            ),
            (
                "binNumber",
                "bin_no",
                NeutralType::Int32,
                false,
                true,
                None,
                false
            ),
        ]
    );
    let declared: Vec<&str> = product.declared_attributes().map(|a| a.name()).collect();
    assert_eq!(declared, ["id", "stockCode", "binNumber"]);
    assert_eq!(
        product.attribute("stockCode").unwrap().column(),
        "stock_code"
    );
    assert!(product.attribute("sku").is_none());

    let indices: Vec<(&str, Vec<&str>, bool)> = product
        .indices()
        .map(|index| {
            (
                index.name(),
                index.attributes().map(|a| a.name()).collect(),
                index.unique(),
            )
        })
        .collect();
    assert_eq!(
        indices,
        [
            ("products_pk", vec!["id"], true),
            ("products_sku", vec!["stockCode"], true),
        ]
    );
    let authored: Vec<&str> = product
        .authored_indices()
        .map(|index| index.name())
        .collect();
    assert_eq!(authored, ["products_sku"]);

    let rate = model.entity(&EntityIdentity::new(None, "Rate")).unwrap();
    assert_eq!(rate.persistence(), PersistenceMode::ReadOnly);
    assert_eq!(rate.table(), Some("rates"));
    let rate_indices: Vec<&str> = rate.indices().map(|index| index.name()).collect();
    assert_eq!(rate_indices, ["rates_pk"]);
    assert!(
        model
            .entity(&EntityIdentity::new(None, "Missing"))
            .is_none()
    );
}

#[derive(Entity)]
#[parallax(namespace = "Sales", table = "orders")]
pub struct Order {
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "lines")]
pub struct Line {
    #[parallax(primary_key)]
    pub order_id: i64,
    #[parallax(primary_key)]
    pub line_no: i32,
    #[parallax(name = "validStart")]
    pub starts: i64,
}

#[test]
fn build_reports_every_formation_issue_in_canonical_order() {
    let refused = TypedModel::builder()
        .entity::<Order>()
        .entity::<Line>()
        .entity::<Line>()
        .build()
        .unwrap_err();
    assert_eq!(
        issues(&refused),
        [
            ("Line".to_owned(), "metamodel-duplicate-entity-identity"),
            ("Line".to_owned(), "metamodel-primary-key-multiple"),
            (
                "Line.validStart".to_owned(),
                "metamodel-temporal-member-reserved"
            ),
            (
                "Sales.Order".to_owned(),
                "metamodel-invalid-entity-identity"
            ),
            ("Sales.Order".to_owned(), "metamodel-primary-key-missing"),
        ]
    );
    let multiple = (&refused)
        .into_iter()
        .find(|issue| issue.code() == "metamodel-primary-key-multiple")
        .unwrap();
    let related: Vec<String> = multiple.related().iter().map(ToString::to_string).collect();
    assert_eq!(related, ["Line.orderId", "Line.lineNo"]);
    assert_eq!(
        multiple.message(),
        "2 primary-key attributes are declared; exactly one is allowed"
    );
    let report = refused.to_string();
    assert!(
        report
            .starts_with("model refused, 5 issues:\n  Line  metamodel-duplicate-entity-identity  ")
    );
}

#[test]
fn a_single_issue_reads_in_the_singular() {
    let refused = TypedModel::builder()
        .entity::<Rate>()
        .entity::<Rate>()
        .build()
        .unwrap_err();
    assert_eq!(
        issues(&refused),
        [("Rate".to_owned(), "metamodel-duplicate-entity-identity")]
    );
    assert!(refused.to_string().starts_with("model refused, 1 issue:\n"));
    let error: &dyn std::error::Error = &refused;
    assert!(error.source().is_none());
}
