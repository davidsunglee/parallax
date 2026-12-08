use crate::{
    AttributeDeclaration, EntityDeclaration, EntityIdentity, NeutralType, PrimaryKeyGeneration,
    Temporality, form_model,
};

/// Neither frontend reaches the rule: the schema refuses a second version and
/// the derive's header declares one.
#[test]
fn every_version_of_an_entity_declaring_several_is_related() {
    let version =
        |name| AttributeDeclaration::new(name, NeutralType::Int64, None).optimistic_locking(true);
    let declaration = EntityDeclaration::new(EntityIdentity::new(None, "Ledger"))
        .table(Some("ledger"))
        .temporality(Some(Temporality::TransactionTime))
        .attributes([
            AttributeDeclaration::new("id", NeutralType::Int64, None)
                .primary_key(Some(PrimaryKeyGeneration::ApplicationAssigned)),
            version("rev"),
            version("version"),
        ]);
    let refused = form_model(vec![declaration]).unwrap_err();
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
    let axis = || vec!["Ledger transaction-time axis".to_owned()];
    assert_eq!(
        found,
        [
            (
                "Ledger".to_owned(),
                "concurrency-multiple-version-attributes",
                vec!["Ledger.rev".to_owned(), "Ledger.version".to_owned()]
            ),
            (
                "Ledger.rev".to_owned(),
                "concurrency-temporal-explicit-version",
                axis()
            ),
            (
                "Ledger.version".to_owned(),
                "concurrency-temporal-explicit-version",
                axis()
            ),
        ]
    );
}
