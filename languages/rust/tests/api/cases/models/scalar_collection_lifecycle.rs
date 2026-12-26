use parallax::BuildError;
use parallax::prelude::*;

#[derive(ValueObject)]
pub struct Route {
    pub stops: Vec<String>,
}

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility", table = "tag_ledger")]
#[parallax(optimistic_locking(version: i32))]
pub struct TagLedger {
    #[parallax(primary_key)]
    pub id: i64,
    #[parallax(max_length = 16)]
    pub label: String,
    pub tags: Vec<String>,
    pub route: Option<Route>,
}

#[derive(Entity)]
#[parallax(
    namespace = "parallax.compatibility",
    table = "tag_log",
    temporality = transaction_time
)]
pub struct TagLog {
    #[parallax(primary_key)]
    pub id: i64,
    pub tags: Vec<String>,
}

#[derive(Entity)]
#[parallax(
    namespace = "parallax.compatibility",
    table = "tag_span",
    temporality = bitemporal
)]
pub struct TagSpan {
    #[parallax(primary_key)]
    pub id: i64,
    pub amount: i64,
    pub marks: Vec<i32>,
}

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility", table = "tag_asset")]
#[parallax(strategy = table_per_hierarchy, tag(column = "kind"), variants(TagPhone, TagDesk))]
pub struct TagAsset {
    #[parallax(primary_key)]
    pub id: i64,
    pub tags: Vec<String>,
}

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility")]
#[parallax(role = abstract_subtype, variants(TagPhone))]
pub struct TagDevice {
    #[parallax(parent)]
    pub asset: TagAsset,
    pub ports: Vec<i32>,
}

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility", tag_value = "phone")]
pub struct TagPhone {
    #[parallax(parent)]
    pub device: TagDevice,
    pub numbers: Vec<String>,
    pub codes: Vec<Vec<u8>>,
}

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility", tag_value = "desk")]
pub struct TagDesk {
    #[parallax(parent)]
    pub asset: TagAsset,
    pub legs: Vec<String>,
}

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility")]
#[parallax(strategy = table_per_concrete_subtype, variants(TagDrill, TagSaw))]
pub struct TagKit {
    #[parallax(primary_key)]
    pub id: i64,
    pub tags: Vec<String>,
}

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility", table = "tag_drill")]
pub struct TagDrill {
    #[parallax(parent)]
    pub kit: TagKit,
    pub bits: Vec<i32>,
}

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility", table = "tag_saw")]
pub struct TagSaw {
    #[parallax(parent)]
    pub kit: TagKit,
    pub blades: Vec<String>,
}

pub fn model() -> Result<TypedModel, BuildError> {
    TypedModel::builder()
        .entity::<TagLedger>()
        .entity::<TagLog>()
        .entity::<TagSpan>()
        .entity::<TagAsset>()
        .entity::<TagDevice>()
        .entity::<TagPhone>()
        .entity::<TagDesk>()
        .entity::<TagKit>()
        .entity::<TagDrill>()
        .entity::<TagSaw>()
        .build()
}
