use parallax::prelude::*;

#[derive(Entity)]
#[parallax(table = "readings")]
pub struct Reading {
    #[parallax(primary_key)]
    pub value: f64,
}

fn main() {}
