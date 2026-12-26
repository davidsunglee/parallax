use parallax::BuildError;
use parallax::prelude::*;

#[derive(Entity)]
#[parallax(
    namespace = "parallax.compatibility",
    table = "string_family",
    storage(document(column = "payload"))
)]
#[parallax(strategy = table_per_hierarchy, tag(column = "kind"), variants(StringLeaf))]
pub struct StringRoot {
    #[parallax(primary_key)]
    pub id: String,
    pub label: String,
}

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility", tag_value = "leaf")]
#[parallax(one_to_many(children: StringLink, join(id = parent_id), order_by(id)))]
pub struct StringLeaf {
    #[parallax(parent)]
    pub root: StringRoot,
}

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility", table = "string_link")]
#[parallax(storage(document(column = "payload")))]
#[parallax(reverse_of(parent: StringLeaf.children))]
pub struct StringLink {
    #[parallax(primary_key)]
    pub id: String,
    pub parent_id: Option<String>,
    pub label: String,
}

pub fn model() -> Result<TypedModel, BuildError> {
    TypedModel::builder()
        .entity::<StringRoot>()
        .entity::<StringLeaf>()
        .entity::<StringLink>()
        .build()
}
