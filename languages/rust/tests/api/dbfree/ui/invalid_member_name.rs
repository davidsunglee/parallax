use parallax::prelude::*;

#[derive(Entity)]
#[parallax(table = "stock")]
pub struct Stock {
    #[parallax(primary_key)]
    pub _id: i64,
}

fn main() {}
