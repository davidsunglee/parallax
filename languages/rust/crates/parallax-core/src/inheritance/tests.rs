use crate::{
    AttributeDeclaration, EntityDeclaration, EntityIdentity, EntityReference, Inheritance,
    InheritanceStrategy, NeutralType, PersistenceMode, PrimaryKeyGeneration, form_model,
};

/// Neither frontend reaches the rule: the schema refuses a subtype's
/// persistence and so does the derive.
#[test]
fn a_subtype_that_declares_a_persistence_mode_is_refused_at_the_subtype() {
    let root = EntityDeclaration::new(EntityIdentity::new(None, "Payment"))
        .table(Some("payments"))
        .attributes([AttributeDeclaration::new("id", NeutralType::Int64, None)
            .primary_key(Some(PrimaryKeyGeneration::ApplicationAssigned))])
        .inheritance(Some(Inheritance::Root(
            InheritanceStrategy::TablePerHierarchy {
                tag_column: "kind".into(),
            },
        )));
    let card = EntityDeclaration::new(EntityIdentity::new(None, "CardPayment"))
        .persistence(Some(PersistenceMode::ReadOnly))
        .inheritance(Some(Inheritance::ConcreteSubtype {
            parent: EntityReference::parse("Payment"),
            tag_value: Some("card".into()),
        }));
    let refused = form_model(vec![root, card]).unwrap_err();
    let found: Vec<(String, &str, Vec<String>)> = refused
        .iter()
        .map(|issue| {
            (
                issue.location().to_string(),
                issue.code(),
                issue.related().iter().map(ToString::to_string).collect(),
            )
        })
        .collect();
    assert_eq!(
        found,
        [(
            "CardPayment".to_owned(),
            "inheritance-persistence-not-root-owned",
            vec!["Payment".to_owned()]
        )]
    );
}
