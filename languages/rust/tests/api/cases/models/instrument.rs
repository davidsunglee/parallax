use parallax::prelude::*;
use parallax::{BuildError, Numeric};

#[derive(Entity)]
#[parallax(
    namespace = "parallax.compatibility",
    table = "instrument",
    temporality = bitemporal
)]
#[parallax(strategy = table_per_hierarchy, tag(column = "kind"), variants(Bond, Stock))]
pub struct Instrument {
    #[parallax(primary_key)]
    pub id: i64,
    #[parallax(numeric(18, 2))]
    pub price: Numeric,
}

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility", tag_value = "bond")]
pub struct Bond {
    #[parallax(parent)]
    pub instrument: Instrument,
    #[parallax(numeric(18, 2))]
    pub coupon: Option<Numeric>,
}

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility", tag_value = "stock")]
pub struct Stock {
    #[parallax(parent)]
    pub instrument: Instrument,
    #[parallax(max_length = 8)]
    pub ticker: Option<String>,
}

pub fn model() -> Result<TypedModel, BuildError> {
    TypedModel::builder()
        .entity::<Instrument>()
        .entity::<Bond>()
        .entity::<Stock>()
        .build()
}
