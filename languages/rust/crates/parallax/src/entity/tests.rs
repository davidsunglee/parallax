use super::Field;

/// The derive builds field tokens in a constant; this builds one at run time.
#[test]
fn a_field_token_carries_its_canonical_name() {
    assert_eq!(Field::<(), i64>::new("orderId").name(), "orderId");
}
