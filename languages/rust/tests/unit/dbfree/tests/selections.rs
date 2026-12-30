//! Preparing a Model Selection through core's public items: the edition it
//! is named, and what preparation refuses before anything is served.

use parallax_core::{
    AttributeDeclaration, DatabaseBinding, DatabaseLocation, Dialect, DomainModel,
    EntityDeclaration, EntityIdentity, ErrorKind, ModelSelection, NeutralType,
    PrimaryKeyGeneration, ServingModel, form_model,
};

fn model() -> DomainModel {
    form_model(vec![
        EntityDeclaration::new(EntityIdentity::new(None, "Wallet"))
            .table(Some("wallet"))
            .attributes([AttributeDeclaration::new("id", NeutralType::Int64, None)
                .primary_key(Some(PrimaryKeyGeneration::ApplicationAssigned))]),
    ])
    .unwrap()
}

fn binding(default: Option<&str>) -> DatabaseBinding {
    DatabaseBinding::new(
        &Dialect::POSTGRES,
        "schema",
        default.map(|schema| DatabaseLocation::new(vec![schema.to_owned()])),
        [],
        [],
        [],
    )
}

/// The number `n` of an edition spelled `static-<n>`.
fn static_number(selection: &ModelSelection<()>) -> u64 {
    let edition = selection.edition().as_str();
    edition.strip_prefix("static-").unwrap().parse().unwrap()
}

#[test]
fn a_selection_is_named_by_the_edition_its_publisher_chose() {
    let selection =
        ModelSelection::prepare(model(), &binding(Some("px")), "2026-12-a", ()).unwrap();
    assert_eq!(*selection.edition(), "2026-12-a");
    assert_eq!(selection.edition(), "2026-12-a");
    assert_eq!(selection.edition().to_string(), "2026-12-a");
    let serving = ServingModel::new(selection);
    assert_eq!(serving.current().edition(), "2026-12-a");
    assert!(
        format!("{serving:?}").contains(r#"ModelSelection { edition: ModelEdition("2026-12-a")"#)
    );
}

#[test]
fn an_empty_edition_is_refused_before_the_binding_is_resolved() {
    let refused = ModelSelection::prepare(model(), &binding(None), "", ()).unwrap_err();
    assert_eq!(
        (refused.kind(), refused.code(), refused.edition()),
        (ErrorKind::Usage, "model-edition-empty", None)
    );
}

#[test]
fn a_binding_that_does_not_place_the_model_refuses_its_preparation() {
    let refused = ModelSelection::prepare(model(), &binding(None), "a", ()).unwrap_err();
    assert_eq!(refused.code(), "binding-resolution-rejected");
    let refused = ModelSelection::prepare_static(model(), &binding(None), ()).unwrap_err();
    assert_eq!(refused.code(), "binding-resolution-rejected");
}

#[test]
fn each_static_selection_is_named_afresh_from_the_process_wide_sequence() {
    let first = ModelSelection::prepare_static(model(), &binding(Some("px")), ()).unwrap();
    let second = ModelSelection::prepare_static(model(), &binding(Some("px")), ()).unwrap();
    assert!(static_number(&first) < static_number(&second));
    assert_ne!(first.edition(), second.edition());
}
