use std::path::Path;

use crate::api_calls::ApiCalls;
use crate::case::Case;

/// The stand-in answers a key reservation with no sequence, which the call
/// taking the insertion then refuses.
#[tokio::test]
async fn an_input_refused_after_a_statement_is_not_observed_as_refused() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../..")
        .canonicalize()
        .unwrap();
    let keyless = "
shape: rejected
model: models/pk-sequence.yaml
when: { write: { mutation: insert, entity: parallax.compatibility.Badge, row: { holder: Bo } } }
";
    let case = Case::decode(&root, "case.yaml".to_owned(), keyless).unwrap();
    let set_up = case.set_up_offline().await.unwrap();
    let Err(failure) = set_up.perform(&ApiCalls::wire()).await else {
        panic!("the refusal was observed");
    };
    assert_eq!(
        failure.to_string(),
        "the write presented 1 statement(s) before key-sequence-missing refused it"
    );
}
