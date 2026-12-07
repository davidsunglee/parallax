use parallax::prelude::*;

#[derive(Entity)]
#[parallax(table = "stock")]
pub struct Stock {
    #[parallax(primary_key)]
    pub id: i64,
    #[parallax(max_length = 5)]
    pub quantity: i32,
}

fn main() {}
