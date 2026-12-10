use super::{Field, RelationshipToken, TokenPath, peer_key};

/// The derive builds tokens in a constant; these build them at run time.
#[test]
fn a_field_token_carries_its_canonical_name() {
    assert_eq!(Field::<(), i64>::new("orderId").name(), "orderId");
    let path = TokenPath::SCOPE.then("customer");
    assert_eq!(Field::<(), i64>::under(&path, "orderId").name(), "orderId");
    assert_eq!(RelationshipToken::new("customer").name(), "customer");
    assert_eq!(RelationshipToken::under(&path, "region").name(), "region");
}

#[test]
fn a_peer_key_tells_member_names_apart() {
    assert_ne!(peer_key("orders"), peer_key("order"));
    assert_eq!(peer_key("orders"), peer_key("orders"));
}
