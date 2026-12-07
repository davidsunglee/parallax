use super::{canonical_name, variant_name};

#[test]
fn underscores_become_capitals() {
    assert_eq!(canonical_name("display_name"), "displayName");
    assert_eq!(canonical_name("line_items"), "lineItems");
    assert_eq!(canonical_name("id"), "id");
    assert_eq!(canonical_name("line2_item"), "line2Item");
    assert_eq!(variant_name("read_only"), "ReadOnly");
}
