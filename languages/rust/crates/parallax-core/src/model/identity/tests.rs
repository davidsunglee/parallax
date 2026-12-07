use super::{EntityIdentity, default_column};

#[test]
fn default_column_follows_the_portable_vectors() {
    let vectors = [
        ("id", "id"),
        ("personId", "person_id"),
        ("taxID", "tax_i_d"),
        ("line2Item", "line2_item"),
        ("already_snake", "already_snake"),
        ("legacy_ID", "legacy__i_d"),
    ];
    for (name, column) in vectors {
        assert_eq!(default_column(name), column);
    }
}

#[test]
fn identities_follow_the_identifier_constraint() {
    let canonical = [
        EntityIdentity::new(None, "Order"),
        EntityIdentity::new(Some("sales.eu2"), "Order2"),
    ];
    let refused = [
        EntityIdentity::new(Some(""), "Order"),
        EntityIdentity::new(Some("Sales"), "Order"),
        EntityIdentity::new(Some("sales..x"), "Order"),
        EntityIdentity::new(Some("sales_x"), "Order"),
        EntityIdentity::new(None, "order"),
        EntityIdentity::new(None, ""),
        EntityIdentity::new(None, "Or_der"),
    ];
    assert!(canonical.iter().all(EntityIdentity::is_canonical));
    assert!(!refused.iter().any(EntityIdentity::is_canonical));
}
