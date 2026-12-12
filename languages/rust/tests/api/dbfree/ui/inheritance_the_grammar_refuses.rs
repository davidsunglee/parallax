use parallax::prelude::*;

#[derive(Entity)]
#[parallax(table = "payments", strategy = table_per_hierarchy, tag(column = "kind"))]
pub struct Payment {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "a", strategy = table_per_table, tag(column = "kind"))]
pub struct UnknownStrategy {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "b", strategy = table_per_hierarchy, strategy = table_per_hierarchy, tag(column = "kind"))]
pub struct RepeatedStrategy {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "c", strategy = table_per_hierarchy, tag(name = "kind"))]
pub struct UnknownTagKey {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "d", strategy = table_per_hierarchy, tag())]
pub struct TagWithoutColumn {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "e", strategy = table_per_hierarchy, tag(column = ""))]
pub struct EmptyTagColumn {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(role = concrete_subtype)]
pub struct UnknownRole {
    #[parallax(parent)]
    pub payment: Payment,
}

#[derive(Entity)]
pub struct ParentWithAnotherKey {
    #[parallax(parent, read_only)]
    pub payment: Payment,
}

#[derive(Entity)]
pub struct ParentWithAnotherAttribute {
    #[parallax(parent)]
    #[parallax(read_only)]
    pub payment: Payment,
}

#[derive(Entity)]
pub struct TwoParents {
    #[parallax(parent)]
    pub payment: Payment,
    #[parallax(parent)]
    pub other: Payment,
}

#[derive(Entity)]
#[parallax(table = "f", strategy = table_per_hierarchy, tag(column = "kind", column = "type"))]
pub struct TagWithMoreThanItsColumn {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(tag_value = "")]
pub struct EmptyTagValue {
    #[parallax(parent)]
    pub payment: Payment,
}

#[derive(Entity)]
#[parallax(tag_value = "listed", variants(Payment))]
pub struct ConcreteListingVariants {
    #[parallax(parent)]
    pub payment: Payment,
}

#[derive(Entity)]
#[parallax(table = "g", variants(Payment))]
pub struct StandaloneListingVariants {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "h", strategy = table_per_hierarchy, tag(column = "kind"), variants(Vec<Payment>))]
pub struct GenericVariant {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "i", strategy = table_per_hierarchy, tag(column = "kind"), variants(), variants())]
pub struct RepeatedVariants {
    #[parallax(primary_key)]
    pub id: i64,
}

fn main() {}
