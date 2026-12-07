use parallax::prelude::*;

#[derive(Entity)]
#[parallax(table = "sensors")]
pub struct Sensor {
    #[parallax(primary_key)]
    pub id: i64,
    pub reading: u8,
}

fn main() {}
