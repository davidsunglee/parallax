use parallax::prelude::*;
use parallax::{BuildError, Uuid};

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility", table = "int32_parent")]
#[parallax(one_to_many(children: Int32Child, join(id = parent_id), order_by(id)))]
pub struct Int32Parent {
    #[parallax(primary_key)]
    pub id: i32,
    pub label: String,
}

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility", table = "int32_child")]
#[parallax(reverse_of(parent: Int32Parent.children))]
pub struct Int32Child {
    #[parallax(primary_key)]
    pub id: i32,
    pub parent_id: i32,
}

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility", table = "int64_parent")]
#[parallax(one_to_many(children: Int64Child, join(id = parent_id), order_by(id)))]
pub struct Int64Parent {
    #[parallax(primary_key)]
    pub id: i64,
    pub label: String,
}

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility", table = "int64_child")]
#[parallax(reverse_of(parent: Int64Parent.children))]
pub struct Int64Child {
    #[parallax(primary_key)]
    pub id: i64,
    pub parent_id: i64,
}

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility", table = "string_parent")]
#[parallax(one_to_many(children: StringChild, join(id = parent_id), order_by(id)))]
pub struct StringParent {
    #[parallax(primary_key)]
    pub id: String,
    pub label: String,
}

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility", table = "string_child")]
#[parallax(reverse_of(parent: StringParent.children))]
pub struct StringChild {
    #[parallax(primary_key)]
    pub id: String,
    pub parent_id: String,
}

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility", table = "uuid_parent")]
#[parallax(one_to_many(children: UuidChild, join(id = parent_id), order_by(id)))]
pub struct UuidParent {
    #[parallax(primary_key)]
    pub id: Uuid,
    pub label: String,
}

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility", table = "uuid_child")]
#[parallax(reverse_of(parent: UuidParent.children))]
pub struct UuidChild {
    #[parallax(primary_key)]
    pub id: Uuid,
    pub parent_id: Uuid,
}

pub fn model() -> Result<TypedModel, BuildError> {
    TypedModel::builder()
        .entity::<Int32Parent>()
        .entity::<Int32Child>()
        .entity::<Int64Parent>()
        .entity::<Int64Child>()
        .entity::<StringParent>()
        .entity::<StringChild>()
        .entity::<UuidParent>()
        .entity::<UuidChild>()
        .build()
}
