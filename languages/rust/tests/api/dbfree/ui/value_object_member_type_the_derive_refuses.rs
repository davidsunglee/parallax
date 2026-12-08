use parallax::prelude::*;

#[derive(ValueObject)]
pub struct Tags {
    pub labels: std::collections::HashSet<String>,
}

#[derive(ValueObject)]
pub struct Price {
    pub amount: rust_decimal::Decimal,
}

#[derive(ValueObject)]
pub struct Matrix {
    pub rows: Vec<Vec<i64>>,
}

fn main() {}
