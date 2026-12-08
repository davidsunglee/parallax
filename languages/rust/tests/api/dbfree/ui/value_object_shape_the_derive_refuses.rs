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

#[derive(ValueObject)]
pub struct Tagged<T> {
    pub tag: T,
}

#[derive(ValueObject)]
pub struct Borrowed<'a> {
    pub text: &'a str,
}

#[derive(ValueObject)]
pub struct Nothing {}

fn main() {}
