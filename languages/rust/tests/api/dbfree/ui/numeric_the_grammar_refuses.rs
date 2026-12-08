use parallax::prelude::*;

#[derive(Entity)]
#[parallax(table = "a")]
pub struct NegativePrecision {
    #[parallax(primary_key)]
    pub id: i64,
    #[parallax(numeric(-1, 0))]
    pub total: rust_decimal::Decimal,
}

#[derive(Entity)]
#[parallax(table = "b")]
pub struct ScaleBeyondU32 {
    #[parallax(primary_key)]
    pub id: i64,
    #[parallax(numeric(1, 4294967296))]
    pub total: rust_decimal::Decimal,
}

#[derive(Entity)]
#[parallax(table = "c")]
pub struct ThreeNumericArguments {
    #[parallax(primary_key)]
    pub id: i64,
    #[parallax(numeric(1, 0, 0))]
    pub total: rust_decimal::Decimal,
}

#[derive(Entity)]
#[parallax(table = "d")]
pub struct RepeatedNumeric {
    #[parallax(primary_key)]
    pub id: i64,
    #[parallax(numeric(1, 0), numeric(2, 0))]
    pub total: rust_decimal::Decimal,
}

fn main() {}
