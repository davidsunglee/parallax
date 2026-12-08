use super::*;
use crate::NeutralType;
use crate::model::declaration::{AttributeDeclaration, PrimaryKeyGeneration};

#[test]
fn an_authored_index_name_that_is_no_member_identifier_is_refused_once() {
    let declaration = EntityDeclaration::new(EntityIdentity::new(None, "Product"))
        .table(Some("products"))
        .attributes([
            AttributeDeclaration::new("id", NeutralType::Int64, None)
                .primary_key(Some(PrimaryKeyGeneration::ApplicationAssigned)),
            AttributeDeclaration::new("sku", NeutralType::String, None),
        ])
        .indices([
            IndexDeclaration::new("By SKU", ["sku"], true),
            IndexDeclaration::new("By SKU", ["sku"], true),
            IndexDeclaration::new("by_sku_2", ["sku"], false),
        ]);
    let found: Vec<(String, &str)> = resolve(vec![declaration])
        .unwrap_err()
        .into_iter()
        .map(Issue::into_model_issue)
        .map(|issue| (issue.location().to_string(), issue.code()))
        .collect();
    assert_eq!(
        found,
        [
            (
                "Product.By SKU".to_owned(),
                "metamodel-invalid-index-identity"
            ),
            (
                "Product.By SKU".to_owned(),
                "metamodel-index-identity-duplicate"
            ),
        ]
    );
}

#[test]
fn an_index_naming_no_attribute_is_empty() {
    let declaration = EntityDeclaration::new(EntityIdentity::new(None, "Product"))
        .table(Some("products"))
        .attributes([AttributeDeclaration::new("id", NeutralType::Int64, None)
            .primary_key(Some(PrimaryKeyGeneration::ApplicationAssigned))])
        .indices([IndexDeclaration::new(
            "by_nothing",
            Vec::<String>::new(),
            false,
        )]);
    let found: Vec<(String, &str)> = resolve(vec![declaration])
        .unwrap_err()
        .into_iter()
        .map(Issue::into_model_issue)
        .map(|issue| (issue.location().to_string(), issue.code()))
        .collect();
    assert_eq!(
        found,
        [("Product.by_nothing".to_owned(), "metamodel-index-empty")]
    );
}
