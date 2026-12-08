use parallax::prelude::*;

#[derive(Entity)]
#[parallax(table = "payments", strategy = table_per_hierarchy, tag(column = "kind"))]
pub struct Payment {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(strategy = table_per_concrete_subtype)]
pub struct SubtypeWithStrategy {
    #[parallax(parent)]
    pub payment: Payment,
}

#[derive(Entity)]
#[parallax(persistence = read_only)]
pub struct SubtypeWithPersistence {
    #[parallax(parent)]
    pub payment: Payment,
}

#[derive(Entity)]
#[parallax(table = "a", role = abstract_subtype)]
pub struct RoleWithoutParent {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(strategy = table_per_concrete_subtype, tag(column = "kind"))]
pub struct TagOnConcreteSubtypeRoot {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(tag(column = "kind"))]
pub struct TagOnSubtype {
    #[parallax(parent)]
    pub payment: Payment,
}

#[derive(Entity)]
#[parallax(table = "b", strategy = table_per_hierarchy)]
pub struct HierarchyRootWithoutTag {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "c", tag_value = "c")]
pub struct TagValueOnStandalone {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(role = abstract_subtype, tag_value = "d")]
pub struct TagValueOnAbstractSubtype {
    #[parallax(parent)]
    pub payment: Payment,
}

#[derive(Entity)]
#[parallax(strategy = table_per_hierarchy, tag(column = "kind"))]
pub struct HierarchyRootWithoutTable {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "e", strategy = table_per_concrete_subtype)]
pub struct ConcreteSubtypeRootWithTable {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "f", role = abstract_subtype)]
pub struct AbstractSubtypeWithTable {
    #[parallax(parent)]
    pub payment: Payment,
}

#[derive(Entity)]
#[parallax(table = "things")]
pub struct StandaloneWithoutMembers {}

fn main() {}
