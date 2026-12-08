use parallax_yaml_json::Document;

use super::read;
use crate::element::{Element, Refusal};

#[test]
fn a_word_other_than_application_assigned_is_a_schema_violation() {
    let document = Document::String("database-identity".to_owned());
    assert!(matches!(
        read(&Element::root(&document)),
        Err(Refusal::Schema(violation)) if violation.rule() == "oneOf"
    ));
}
