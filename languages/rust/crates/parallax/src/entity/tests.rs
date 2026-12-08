use super::{Field, Related};

/// The derive builds tokens in a constant; these build them at run time.
#[test]
fn a_field_token_carries_its_canonical_name() {
    assert_eq!(Field::<(), i64>::new("orderId").name(), "orderId");
}

#[test]
fn a_relationship_token_carries_its_canonical_name() {
    assert_eq!(Related::<(), ()>::new("orderLines").name(), "orderLines");
}
