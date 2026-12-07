use super::ModelLocation;
use crate::model::EntityIdentity;

#[test]
fn an_entity_sorts_before_its_attributes_and_its_attributes_before_its_indices() {
    let entity = || EntityIdentity::new(None, "Order");
    let locations = [
        ModelLocation::Entity(entity()),
        ModelLocation::Attribute(entity(), "z".into()),
        ModelLocation::Index(entity(), "a".into()),
        ModelLocation::Entity(EntityIdentity::new(None, "Product")),
    ];
    assert!(locations.windows(2).all(|pair| pair[0] < pair[1]));
}
