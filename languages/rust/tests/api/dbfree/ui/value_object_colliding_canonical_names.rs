use parallax::prelude::*;

#[derive(ValueObject)]
pub struct Address {
    pub street_name: String,
    #[parallax(name = "streetName")]
    pub street: String,
}

fn main() {}
