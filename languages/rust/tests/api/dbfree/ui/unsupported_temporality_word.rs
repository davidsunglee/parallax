use parallax::prelude::*;

#[derive(Entity)]
#[parallax(table = "prices", temporality = valid_time)]
pub struct Price {
    #[parallax(primary_key)]
    pub id: i64,
}

fn main() {}
