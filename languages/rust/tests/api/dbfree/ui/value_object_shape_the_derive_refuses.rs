use parallax::prelude::*;

#[derive(ValueObject)]
pub enum Channel {
    Email,
}

#[derive(ValueObject)]
pub struct Point(f64, f64);

#[derive(ValueObject)]
#[parallax(table = "addresses")]
pub struct Address {
    pub street: String,
}

fn main() {}
