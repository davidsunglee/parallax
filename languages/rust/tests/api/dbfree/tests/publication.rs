//! Preparing and publishing Model Selections, which reaches no database.

use parallax::prelude::*;
use parallax::{ErrorKind, ServingModel, prepare_model};
use parallax_postgres::PostgresBinding;

#[derive(Entity)]
#[parallax(table = "wallet")]
pub struct Wallet {
    #[parallax(primary_key)]
    pub id: i64,
}

fn wallets() -> TypedModel {
    TypedModel::builder().entity::<Wallet>().build().unwrap()
}

fn binding() -> PostgresBinding {
    PostgresBinding::default().default_schema("px")
}

#[test]
fn a_clone_of_a_serving_model_publishes_to_the_one_holder_and_both_print_its_selection() {
    let a = prepare_model(wallets(), binding(), "a").unwrap();
    let serving = ServingModel::new(a.clone());
    let publisher = serving.clone();
    publisher
        .publish(prepare_model(wallets(), binding(), "b").unwrap(), &a)
        .unwrap();
    assert_eq!(serving.current().edition(), "b");
    assert_eq!(
        format!("{:?}", serving.current()),
        r#"ModelSelection { edition: ModelEdition("b"), .. }"#
    );
    assert_eq!(
        format!("{publisher:?}"),
        r#"ServingModel { current: ModelSelection { edition: ModelEdition("b"), .. } }"#
    );
}

#[test]
fn an_empty_edition_is_refused_before_the_binding_is_resolved() {
    let refused = prepare_model(wallets(), PostgresBinding::default(), "").unwrap_err();
    assert_eq!(
        (refused.kind(), refused.code(), refused.edition()),
        (ErrorKind::Usage, "model-edition-empty", None)
    );
    let unplaced = prepare_model(wallets(), PostgresBinding::default(), "a").unwrap_err();
    assert_eq!(unplaced.code(), "binding-resolution-rejected");
}
