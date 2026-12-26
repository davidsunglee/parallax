use parallax::prelude::*;
use parallax::{BuildError, Uuid};

#[derive(Entity)]
#[parallax(
    namespace = "parallax.compatibility",
    storage(document(column = "payload"))
)]
#[parallax(strategy = table_per_concrete_subtype, variants(UuidLeaf))]
pub struct UuidRoot {
    #[parallax(primary_key)]
    pub id: Uuid,
    pub label: String,
}

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility", table = "uuid_leaf")]
#[parallax(one_to_many(children: UuidLink, join(id = parent_id), order_by(id)))]
pub struct UuidLeaf {
    #[parallax(parent)]
    pub root: UuidRoot,
}

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility", table = "uuid_link")]
#[parallax(storage(document(column = "payload")))]
#[parallax(reverse_of(parent: UuidLeaf.children))]
pub struct UuidLink {
    #[parallax(primary_key)]
    pub id: Uuid,
    pub parent_id: Option<Uuid>,
    pub label: String,
}

pub fn model() -> Result<TypedModel, BuildError> {
    TypedModel::builder()
        .entity::<UuidRoot>()
        .entity::<UuidLeaf>()
        .entity::<UuidLink>()
        .build()
}
